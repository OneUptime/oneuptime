//! The hooks of on-call duty's models.

use super::escalation_rule_entries::{
    self as rule_entries, RuleChange, RuleTarget, RuleTargetKind,
};
use super::{
    columns, find_rows, id_of, is_set, is_uuid, moment_of, object, project_of, refuse, table,
    whole_number, IncidentsHookDeps, LIMIT_PER_PROJECT,
};
use crate::live_notifications::{
    normalize_external_calendar_link, HOLIDAYS_PER_CALENDAR, HOLIDAY_MAX_LENGTH_IN_DAYS,
};
use crate::paging_feed::run_text::is_run_status_feed_news;
use crate::paging_feed::runs::tell_run;
use crate::paging_feed::{PagingFeedDeps, RunFeedNews};
use crate::policy_runs::undelivered_level::UndeliveredLevelsRelay;
use crate::schedule_math::{move_moment_to_timezone, move_restriction_times_json_to_timezone};
use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, SecondsFormat, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::relation_id::{read as read_id, read_consistent, stamp};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UpdateBy,
};
use ou_i18n::{to_supported_language, ServerTranslator};
use ou_model_hooks::js;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::record_follow_up;
use ou_model_hooks::resource_rules::{apply_rules_to_new_resource, ruled_resource};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::telephony_config::{
    build_channel_verification_call, build_channel_verification_email,
    build_channel_verification_sms,
};
use ou_notifications::whatsapp_templates::build_whatsapp_verification_code;
use ou_tz::Tz;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use rand::Rng as _;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tracing::{error, warn};
use url::Url;
use uuid::Uuid;

/// Exact Node refusal message (`INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.lastActivePolicyWhileOn`)
/// when deleting or archiving the last active on-call policy of a project that requires one
/// when declaring an incident.
pub const LAST_ACTIVE_ON_CALL_POLICY_MESSAGE: &str = "This project requires an on-call policy when declaring an incident, so at least one active on-call policy must remain. Turn that setting off in Incidents > Settings > Fields & Workflow > On-Call Policy, or add another active on-call policy first.";

/// Registers the hooks of on-call duty's models.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register(
        "OnCallDutyPolicy",
        Arc::new(PolicyHooks {
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
        }),
    )?;
    registry.register(
        "OnCallDutyPolicyEscalationRule",
        Arc::new(EscalationRuleHooks {
            billing_enabled: deps.billing_enabled,
        }),
    )?;
    registry.register(
        "OnCallDutyPolicySchedule",
        Arc::new(ScheduleHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    registry.register(
        "HolidayCalendar",
        Arc::new(HolidayCalendarHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    registry.register_additional(
        "Holiday",
        Arc::new(HolidayHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    for (tbl, target_kind) in [
        ("OnCallDutyPolicyEscalationRuleUser", RuleTargetKind::User),
        ("OnCallDutyPolicyEscalationRuleTeam", RuleTargetKind::Team),
        (
            "OnCallDutyPolicyEscalationRuleSchedule",
            RuleTargetKind::Schedule,
        ),
    ] {
        registry.register(
            tbl,
            Arc::new(EscalationRuleTargetHooks {
                kind: target_kind,
                postgres: deps.postgres.clone(),
                feeds: deps.feeds(),
            }),
        )?;
    }
    for (tbl, rule_col, method_kind) in [
        (
            "UserEmail",
            "userEmailId",
            MethodHookKind::Verifiable(VerifiableChannel::Email),
        ),
        (
            "UserSMS",
            "userSmsId",
            MethodHookKind::Verifiable(VerifiableChannel::Sms),
        ),
        (
            "UserCall",
            "userCallId",
            MethodHookKind::Verifiable(VerifiableChannel::Call),
        ),
        (
            "UserWhatsApp",
            "userWhatsAppId",
            MethodHookKind::Verifiable(VerifiableChannel::WhatsApp),
        ),
        (
            "UserTelegram",
            "userTelegramId",
            MethodHookKind::Verifiable(VerifiableChannel::Telegram),
        ),
        ("UserPush", "userPushId", MethodHookKind::Standard),
        ("UserWebhook", "userWebhookId", MethodHookKind::Webhook),
        (
            "UserSlack",
            "userSlackId",
            MethodHookKind::Workspace {
                workspace_type: "Slack",
                account_id_col: "slackUserId",
                account_name_col: "slackUserName",
            },
        ),
        (
            "UserMicrosoftTeams",
            "userMicrosoftTeamsId",
            MethodHookKind::Workspace {
                workspace_type: "MicrosoftTeams",
                account_id_col: "microsoftTeamsUserId",
                account_name_col: "microsoftTeamsUserName",
            },
        ),
        (
            "UserMattermost",
            "userMattermostId",
            MethodHookKind::Workspace {
                workspace_type: "Mattermost",
                account_id_col: "mattermostUserId",
                account_name_col: "mattermostUserName",
            },
        ),
    ] {
        registry.register_additional(
            tbl,
            Arc::new(NotificationMethodHooks {
                rule_column: rule_col,
                kind: method_kind,
                postgres: deps.postgres.clone(),
                encryption_secret: deps.encryption_secret.clone(),
                billing_enabled: deps.billing_enabled,
            }),
        )?;
    }
    registry.register(
        "OnCallDutyPolicyExecutionLog",
        Arc::new(RunHooks {
            postgres: deps.postgres.clone(),
            dashboard_url: deps.dashboard_url.clone(),
            cache: deps.cache.clone(),
        }),
    )?;
    registry.register(
        "UserOnCallLog",
        Arc::new(PageHooks {
            undelivered_levels: deps.undelivered_levels.clone(),
        }),
    )?;
    registry.register("UserOnCallShiftReminder", Arc::new(ShiftReminderHooks))?;
    Ok(())
}

/// The fewest minutes before a shift a reminder may be sent (`MIN_MINUTES_BEFORE_SHIFT`).
const MIN_MINUTES_BEFORE_SHIFT: i64 = 15;
/// The most: two weeks (`MAX_MINUTES_BEFORE_SHIFT`).
const MAX_MINUTES_BEFORE_SHIFT: i64 = 14 * 24 * 60;
/// The two names of a reminder's owner, ID column first.
const USER_KEYS: [&str; 2] = ["userId", "user"];

/// "Remind me N minutes before my shift" (`UserOnCallShiftReminderService`): every reminder
/// has an owner - the session user when the client names none, so the settings page posts
/// `{ minutesBeforeShift }` alone - a project, and a lead time from 15 minutes to two weeks,
/// and a person has one reminder for each lead time.
struct ShiftReminderHooks;

/// The lead time `value` holds, refused unless it is a whole number of minutes in bounds
/// (`validateMinutesBeforeShift`).
fn minutes_before_shift(value: Option<&Value>) -> Result<i64, DbError> {
    match whole_number(value) {
        Some(minutes) if (MIN_MINUTES_BEFORE_SHIFT..=MAX_MINUTES_BEFORE_SHIFT).contains(&minutes) => {
            Ok(minutes)
        }
        _ => refuse(format!(
            "Reminder lead time must be a whole number of minutes between {MIN_MINUTES_BEFORE_SHIFT} and {MAX_MINUTES_BEFORE_SHIFT} (two weeks)."
        )),
    }
}

#[async_trait]
impl ModelHooks for ShiftReminderHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = &create_by.props;
        let Some(project_id) = project_of(&create_by.data, props.tenant_id.as_deref()) else {
            return refuse("projectId is required");
        };
        // The owner the client sent, under either of its names (the two must agree), or the
        // session user when it sent none - written under the ID column alone, so the
        // duplicate check below and the row agree on whose reminder it is.
        let Some(user_id) =
            read_consistent(&create_by.data, &USER_KEYS, "User")?.or(props.user_id.clone())
        else {
            return refuse("userId is required");
        };
        let data = &mut create_by.data;
        stamp(data, &USER_KEYS, Some(&user_id));
        data.insert("projectId".to_string(), Value::String(project_id.clone()));
        let minutes = minutes_before_shift(data.get("minutesBeforeShift"))?;
        data.insert("minutesBeforeShift".to_string(), json!(minutes));

        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(project_id));
        query.insert("userId".to_string(), Value::String(user_id));
        query.insert("minutesBeforeShift".to_string(), json!(minutes));
        let duplicates = ctx
            .service
            .count_by(ctx.table, query, None, &InteractionProps::root(), false)
            .await?;
        if duplicates.count > 0 {
            return refuse(format!(
                "You already have a reminder {minutes} minutes before your shifts."
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(value) = update_by.data.get("minutesBeforeShift") {
            let minutes = minutes_before_shift(Some(value))?;
            update_by
                .data
                .insert("minutesBeforeShift".to_string(), json!(minutes));
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// When an on-call policy's feed starts (`OnCallDutyPolicyCreateCarryForward`): the moment
/// `onBeforeCreate` ran, before the policy is written and so before any entry about it can
/// be, handed to the create's later hooks, along with whether the policy was created with
/// "Page for every new incident and alert" checked (#14336).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallDutyPolicyCreateCarryForward {
    /// When the policy's feed starts.
    pub feed_starts_at: DateTime<Utc>,
    /// Whether `miscDataProps.pageForEveryNewIncidentAndAlert` asked to add default rules.
    pub page_for_every_new_incident_and_alert: bool,
    /// Explicit supported language requested for the auto-created rules, if any.
    pub every_new_event_rules_language: Option<&'static str>,
}

/// Key in `miscDataProps` asking `PolicyHooks` to create catch-all incident and alert
/// routing rules for a newly created on-call policy (`PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY`).
const PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY: &str = "pageForEveryNewIncidentAndAlert";
/// Optional language override for those catch-all rules (`EVERY_NEW_EVENT_RULES_LANGUAGE_KEY`).
const EVERY_NEW_EVENT_RULES_LANGUAGE_KEY: &str = "everyNewEventRulesLanguage";
/// Zero UUID used when pre-checking create RBAC on the rule tables before the policy has an ID.
const RULE_RBAC_PLACEHOLDER_ID: &str = "00000000-0000-0000-0000-000000000000";
/// Maximum character length for generated catch-all rule names (`ColumnLength.Name`).
const MAX_RULE_NAME_CHARS: usize = 100;

fn parse_page_for_every_new_incident_and_alert(
    misc_data_props: &Map<String, Value>,
) -> Result<bool, DbError> {
    match misc_data_props.get(PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        Some(Value::String(raw)) => {
            let trimmed = js::trim(raw);
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("false") {
                Ok(false)
            } else if trimmed.eq_ignore_ascii_case("true") {
                Ok(true)
            } else {
                refuse("pageForEveryNewIncidentAndAlert must be true or false.")
            }
        }
        Some(_) => refuse("pageForEveryNewIncidentAndAlert must be true or false."),
    }
}

fn parse_every_new_event_rules_language(
    misc_data_props: &Map<String, Value>,
) -> Option<&'static str> {
    misc_data_props
        .get(EVERY_NEW_EVENT_RULES_LANGUAGE_KEY)
        .and_then(Value::as_str)
        .and_then(to_supported_language)
}

fn build_catch_all_rule_name(
    translator: ServerTranslator,
    template_key: &str,
    policy_name: &str,
) -> String {
    let trimmed = js::trim(policy_name);
    let fallback_policy = translator.translate_text("the new on-call policy");
    let display_policy = if trimmed.is_empty() {
        fallback_policy.as_str()
    } else {
        trimmed
    };
    let around = translator
        .translate_template(template_key, &[("policy", "x")])
        .chars()
        .count()
        .saturating_sub(1);
    let room = MAX_RULE_NAME_CHARS.saturating_sub(around).max(2);
    let truncated: String = if display_policy.chars().count() > room {
        let mut s: String = display_policy
            .chars()
            .take(room.saturating_sub(1))
            .collect();
        s.push('…');
        s
    } else {
        display_policy.to_string()
    };
    translator.translate_template(template_key, &[("policy", truncated.as_str())])
}

/// An on-call policy (`OnCallDutyPolicyService`).
struct PolicyHooks {
    postgres: Option<PgPool>,
    /// What the policy's feed is written, and its channels told, with.
    feeds: RecordFeeds,
}

/// Reads an optional list of UUIDs from `miscDataProps[key]`, deduplicated case-insensitively
/// while preserving order. Refuses non-arrays or non-UUID entries.
fn read_misc_id_list(
    misc_data_props: &Map<String, Value>,
    key: &str,
    noun: &str,
) -> Result<Vec<String>, DbError> {
    let list = match misc_data_props.get(key) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return refuse(format!("{key} must be a list of {noun} ids.")),
    };
    let mut ids: Vec<String> = Vec::new();
    for entry in list {
        let Some(id) = misc_data_id(entry).filter(|id| is_uuid(id)) else {
            let shown = match entry {
                Value::Object(map)
                    if map.get("_type").and_then(Value::as_str) == Some("ObjectID") =>
                {
                    map.get("value").cloned().unwrap_or(Value::Null)
                }
                other => other.clone(),
            };
            return refuse(format!(
                "{key} must be a list of {noun} ids. {shown} is not one."
            ));
        };
        let id = id.to_lowercase();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

impl PolicyHooks {
    /// What a new policy's create does once the policy is written, but for its follow-up job: its
    /// Level 1 escalation rule with the responders picked, its "On-Call Policy Created" entry,
    /// and the rules that page it for every new incident and alert when asked.
    /// Its project's enabled label rules, then its owner rules, applied to the policy just
    /// created (`OnCallDutyPolicyService.applyLabelAndOwnerRules`). Never fails the create: what
    /// goes wrong is logged.
    async fn apply_label_and_owner_rules(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        policy_id: &str,
    ) {
        let (Some(kind), Ok(project), Ok(policy)) = (
            ruled_resource("OnCallDutyPolicy"),
            Uuid::try_parse(project_id),
            Uuid::try_parse(policy_id),
        ) else {
            return;
        };
        match self.postgres.as_ref().or_else(|| ctx.service.primary_pool()) {
            Some(pool) => {
                apply_rules_to_new_resource(
                    pool,
                    ctx.service,
                    &self.feeds.dashboard_url,
                    kind,
                    project,
                    policy,
                )
                .await;
            }
            None => error!(
                project_id,
                policy_id,
                "Error applying on-call policy rules: the database is not reachable from this process"
            ),
        }
    }

    async fn after_create(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
        (policy_id, project_id): (&str, &str),
        record: &WorkspaceRecord,
    ) -> Result<PgRow, DbError> {
        let (policy_id, project_id) = (policy_id.to_string(), project_id.to_string());
        // Create default Level 1 escalation rule with picked responders from miscDataProps
        // (`#14414` Finding 1).
        let picked_users = read_misc_id_list(&on_create.create_by.misc_data_props, "users", "user")
            .unwrap_or_default();
        let picked_teams = read_misc_id_list(&on_create.create_by.misc_data_props, "teams", "team")
            .unwrap_or_default();
        let picked_schedules = read_misc_id_list(
            &on_create.create_by.misc_data_props,
            "onCallSchedules",
            "on-call schedule",
        )
        .unwrap_or_default();
        if !picked_users.is_empty() || !picked_teams.is_empty() || !picked_schedules.is_empty() {
            if let Ok(esc_table) = table("OnCallDutyPolicyEscalationRule") {
                let mut rule_data = Map::new();
                rule_data.insert("projectId".to_string(), Value::String(project_id.clone()));
                rule_data.insert(
                    "onCallDutyPolicyId".to_string(),
                    Value::String(policy_id.clone()),
                );
                rule_data.insert("name".to_string(), json!("Level 1"));
                rule_data.insert("order".to_string(), json!(1));
                rule_data.insert("escalateAfterInMinutes".to_string(), json!(30));
                if let Some(uid) = on_create.create_by.props.user_id.as_deref() {
                    rule_data.insert("createdByUserId".to_string(), json!(uid));
                }
                let mut rule_create = CreateBy::new(rule_data, InteractionProps::root());
                if !picked_users.is_empty() {
                    rule_create
                        .misc_data_props
                        .insert("users".to_string(), json!(picked_users));
                }
                if !picked_teams.is_empty() {
                    rule_create
                        .misc_data_props
                        .insert("teams".to_string(), json!(picked_teams));
                }
                if !picked_schedules.is_empty() {
                    rule_create
                        .misc_data_props
                        .insert("onCallSchedules".to_string(), json!(picked_schedules));
                }
                if let Err(err) = ctx.service.create_with(esc_table, rule_create).await {
                    warn!(
                        policy_id = %policy_id,
                        project_id = %project_id,
                        error = %err,
                        "failed to create Level 1 escalation rule for new policy"
                    );
                }
            }
        }

        // Its "On-Call Policy Created" entry, in Node's words: its name, description and labels
        // (`OnCallDutyPolicyService.onCreateSuccess`). Its channels hear it from the follow-up job.
        self.feeds
            .write_created(ctx.service, record, &on_create.create_by.props)
            .await;

        let Some(carried) = on_create
            .carry_forward
            .get::<OnCallDutyPolicyCreateCarryForward>()
            .copied()
        else {
            return Ok(created);
        };
        if !carried.page_for_every_new_incident_and_alert {
            return Ok(created);
        }

        let policy_name = created
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();

        let mut language = carried.every_new_event_rules_language;
        if language.is_none() {
            let creator_id = on_create
                .create_by
                .props
                .user_id
                .clone()
                .or_else(|| created.get("createdByUserId").and_then(read_id));
            if let (Some(creator_id), Ok(user_table)) = (creator_id, table("User")) {
                let mut uselect = Map::new();
                uselect.insert("_id".to_string(), Value::Bool(true));
                uselect.insert("language".to_string(), Value::Bool(true));
                if let Ok(creator_uuid) = Uuid::parse_str(&creator_id) {
                    if let Ok(Some(user)) = ctx
                        .service
                        .find_one_by_id(
                            user_table,
                            creator_uuid,
                            Some(&uselect),
                            &InteractionProps::root(),
                        )
                        .await
                    {
                        language = user
                            .get("language")
                            .and_then(Value::as_str)
                            .and_then(to_supported_language);
                    }
                }
            }
        }

        let translator = ServerTranslator::for_reader(language);
        let specs = [
            (
                "IncidentOnCallRule",
                "Page {{policy}} for every incident",
                "Pages this on-call policy for every new incident. Added when the policy was created.",
            ),
            (
                "AlertOnCallRule",
                "Page {{policy}} for every alert",
                "Pages this on-call policy for every new alert. Added when the policy was created.",
            ),
        ];

        for (rule_table_name, name_tpl, desc_key) in specs {
            let Ok(rule_table) = table(rule_table_name) else {
                continue;
            };
            let rule_name = build_catch_all_rule_name(translator, name_tpl, policy_name);
            let rule_desc = translator.translate_text(desc_key);
            let mut data = Map::new();
            data.insert("projectId".to_string(), Value::String(project_id.clone()));
            data.insert("name".to_string(), Value::String(rule_name));
            data.insert("description".to_string(), Value::String(rule_desc));
            data.insert("isEnabled".to_string(), Value::Bool(true));
            data.insert(
                "onCallDutyPolicies".to_string(),
                json!([policy_id.as_str()]),
            );
            if let Some(uid) = on_create.create_by.props.user_id.as_deref() {
                data.insert(
                    "createdByUserId".to_string(),
                    Value::String(uid.to_string()),
                );
            }
            if let Err(err) = ctx
                .service
                .create(rule_table, data, &InteractionProps::root(), Vec::new())
                .await
            {
                warn!(
                    table = rule_table_name,
                    policy_id = %policy_id,
                    project_id = %project_id,
                    error = %err,
                    "failed to create catch-all on-call rule for new policy"
                );
            }
        }

        Ok(created)
    }
}

#[async_trait]
impl ModelHooks for PolicyHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // base: ProjectReferencesService.onBeforeCreate checks the create's references to
        // the project, in PgService's shared layer, before this hook.
        let page_for_every =
            parse_page_for_every_new_incident_and_alert(&create_by.misc_data_props)?;
        let requested_language = parse_every_new_event_rules_language(&create_by.misc_data_props);

        // Validate picked first-level responders (`#14414` Finding 1).
        let picked_users = read_misc_id_list(&create_by.misc_data_props, "users", "user")?;
        let picked_teams = read_misc_id_list(&create_by.misc_data_props, "teams", "team")?;
        let picked_schedules = read_misc_id_list(
            &create_by.misc_data_props,
            "onCallSchedules",
            "on-call schedule",
        )?;
        let has_first_responders =
            !picked_users.is_empty() || !picked_teams.is_empty() || !picked_schedules.is_empty();

        if has_first_responders && !create_by.props.is_root && !create_by.props.is_master_admin {
            if let Some(project_id) =
                project_of(&create_by.data, create_by.props.tenant_id.as_deref())
            {
                let mut placeholder = Map::new();
                placeholder.insert("projectId".to_string(), Value::String(project_id));
                placeholder.insert(
                    "onCallDutyPolicyId".to_string(),
                    Value::String(RULE_RBAC_PLACEHOLDER_ID.to_string()),
                );
                placeholder.insert("name".to_string(), Value::String("Level 1".to_string()));
                placeholder.insert("order".to_string(), json!(1));
                placeholder.insert("escalateAfterInMinutes".to_string(), json!(30));
                let esc_table = table("OnCallDutyPolicyEscalationRule")?;
                ctx.service.rbac().check_create_permission(
                    esc_table,
                    &placeholder,
                    &create_by.props,
                    Vec::new(),
                )?;
            }
        }

        if page_for_every {
            let Some(project_id) =
                project_of(&create_by.data, create_by.props.tenant_id.as_deref())
            else {
                return refuse(
                    "A project is required to page a new on-call policy for every incident and alert.",
                );
            };
            if !create_by.props.is_root && !create_by.props.is_master_admin {
                let mut placeholder = Map::new();
                placeholder.insert("projectId".to_string(), Value::String(project_id));
                placeholder.insert("name".to_string(), Value::String("Rule".to_string()));
                placeholder.insert(
                    "description".to_string(),
                    Value::String("Pages this on-call policy.".to_string()),
                );
                placeholder.insert("isEnabled".to_string(), Value::Bool(true));
                placeholder.insert(
                    "onCallDutyPolicies".to_string(),
                    json!([RULE_RBAC_PLACEHOLDER_ID]),
                );
                for rule_table_name in ["IncidentOnCallRule", "AlertOnCallRule"] {
                    let rule_table = table(rule_table_name)?;
                    ctx.service.rbac().check_create_permission(
                        rule_table,
                        &placeholder,
                        &create_by.props,
                        Vec::new(),
                    )?;
                }
            }
        }

        let carry_forward = OnCallDutyPolicyCreateCarryForward {
            feed_starts_at: Utc::now(),
            page_for_every_new_incident_and_alert: page_for_every,
            every_new_event_rules_language: requested_language,
        };
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carry_forward),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(policy_id) = created.get("_id").and_then(read_id) else {
            return Ok(created);
        };
        let Some(project_id) = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
        else {
            return Ok(created);
        };

        // What the create says of the policy waits for its "On-Call Policy Created" message in its
        // channels, which its follow-up job opens once the create is done
        // (`OnCallDutyPolicyWorkspaceMessages.createChannelsAndInviteUsersToChannels`).
        let record = WorkspaceRecord::new(
            &project_id,
            WorkspaceEventType::OnCallDutyPolicy,
            &policy_id,
        );
        record_follow_up::hold(self.postgres.as_ref(), &record).await;
        // Its label and owner rules, before the rest of its create: its "On-Call Policy Created"
        // entry names the labels they add, its notification rules match on them, and the owners
        // they add wait for it (`applyLabelAndOwnerRules`, run before `announceCreatedPolicy`).
        self.apply_label_and_owner_rules(ctx, &project_id, &policy_id)
            .await;
        let created = self
            .after_create(ctx, on_create, created, (&policy_id, &project_id), &record)
            .await;
        if created.is_err() && !on_create.create_by.caller_holds_follow_up {
            record_follow_up::let_go(self.postgres.as_ref(), &record, false).await;
        }
        created
    }

    async fn after_create_owners(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        if on_create.create_by.caller_holds_follow_up {
            return;
        }
        let Some(policy_id) = created.get("_id").and_then(read_id) else {
            return;
        };
        let Some(project_id) = project_of(created, on_create.create_by.props.tenant_id.as_deref())
        else {
            return;
        };
        let record = WorkspaceRecord::new(
            &project_id,
            WorkspaceEventType::OnCallDutyPolicy,
            &policy_id,
        );
        record_follow_up::let_go(self.postgres.as_ref(), &record, false).await;
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.get("isArchived") == Some(&Value::Bool(true)) {
            let select = columns(&["_id", "projectId", "isArchived"]);
            let updating = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            assert_active_policies_remain_for_removal(ctx, &updating).await?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if on_update.update_by.data.get("isArchived") == Some(&Value::Bool(true))
            && !updated_ids.is_empty()
        {
            if let Some(ref pool) = self.postgres {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "OnCallDutyPolicyTimeLog"
                       SET "endsAt" = NOW(), "updatedAt" = NOW()
                       WHERE "onCallDutyPolicyId" = ANY($1)
                         AND "endsAt" IS NULL
                         AND "deletedAt" IS NULL"#,
                )
                .bind(updated_ids)
                .execute(pool)
                .await
                {
                    error!(
                        error = %err,
                        "Failed to end open OnCallDutyPolicyTimeLog stints for archived policies"
                    );
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["_id", "projectId", "isArchived"]);
        let deleting = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        assert_active_policies_remain_for_removal(ctx, &deleting).await?;
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let Some(ref pool) = self.postgres {
            // 1. Close all open OnCallDutyPolicyTimeLog stints for the deleted policies.
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyId" = ANY($1)
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(deleted_ids)
            .execute(pool)
            .await
            {
                error!(
                    error = %err,
                    "Failed to end open OnCallDutyPolicyTimeLog stints for deleted policies"
                );
            }

            // 2. Soft-delete escalation rules and their responder links (mirroring Node's FK cascade).
            for cascade_table in [
                "OnCallDutyPolicyEscalationRuleUser",
                "OnCallDutyPolicyEscalationRuleTeam",
                "OnCallDutyPolicyEscalationRuleSchedule",
                "OnCallDutyPolicyEscalationRule",
            ] {
                if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "{cascade_table}"
                       SET "deletedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "onCallDutyPolicyId" = ANY($1) AND "deletedAt" IS NULL"#
                )))
                .bind(deleted_ids)
                .execute(pool)
                .await
                {
                    error!(
                        table = cascade_table,
                        error = %err,
                        "Failed to cascade soft-delete escalation rows for deleted policies"
                    );
                }
            }

            // 3. Cancel all active execution runs & their active UserOnCallLog rows (`#14406` F1).
            let stopped_runs: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = 'Execution Completed',
                       "statusMessage" = 'Execution stopped because the on-call duty policy was deleted.',
                       "acknowledgementTimeoutStartedAt" = NULL,
                       "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyId" = ANY($1)
                     AND "status" IN ('Scheduled', 'Started', 'Executing', 'Waiting')
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
            )
            .bind(deleted_ids)
            .fetch_all(pool)
            .await;

            match stopped_runs {
                Ok(run_ids) if !run_ids.is_empty() => {
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "UserOnCallLog"
                           SET "status" = 'Completed',
                               "statusMessage" = 'Stopped because the on-call duty policy was deleted.',
                               "updatedAt" = NOW()
                           WHERE "onCallDutyPolicyExecutionLogId" = ANY($1)
                             AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(&run_ids)
                    .execute(pool)
                    .await
                    {
                        error!(
                            error = %err,
                            "Failed to cancel active UserOnCallLog rows for deleted policies"
                        );
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    error!(
                        error = %err,
                        "Failed to cancel active OnCallDutyPolicyExecutionLog runs for deleted policies"
                    );
                }
            }
        }
        Ok(())
    }
}

/// Refuses deleting or archiving the last active on-call policy of any project whose
/// `Project.requireOnCallPolicyWhenDeclaringIncident` switch is turned on (`#14406` Finding 1).
async fn assert_active_policies_remain_for_removal(
    ctx: HookContext<'_>,
    policies: &[PgRow],
) -> Result<(), DbError> {
    let mut active_by_project: HashMap<String, HashSet<String>> = HashMap::new();
    for policy in policies {
        if policy.get("isArchived") == Some(&Value::Bool(true)) {
            continue;
        }
        let project_id = id_of(policy, "projectId");
        let policy_id = id_of(policy, "_id").to_lowercase();
        if project_id.is_empty() || policy_id.is_empty() {
            continue;
        }
        active_by_project
            .entry(project_id)
            .or_default()
            .insert(policy_id);
    }

    for (project_id, excluded) in active_by_project {
        if excluded.is_empty() {
            continue;
        }
        let proj_rows = find_rows(
            ctx,
            "Project",
            object([("_id", json!(&project_id))]),
            columns(&["requireOnCallPolicyWhenDeclaringIncident"]),
            None,
            1,
        )
        .await?;
        let required = proj_rows
            .first()
            .and_then(|r| r.get("requireOnCallPolicyWhenDeclaringIncident"))
            == Some(&Value::Bool(true));
        if !required {
            continue;
        }

        let limit = u32::try_from(excluded.len().saturating_add(1)).unwrap_or(LIMIT_PER_PROJECT);
        let active_rows = find_rows(
            ctx,
            "OnCallDutyPolicy",
            object([
                ("projectId", json!(&project_id)),
                ("isArchived", json!(false)),
            ]),
            columns(&["_id"]),
            None,
            limit,
        )
        .await?;
        let has_remaining = active_rows.iter().any(|row| {
            let id = id_of(row, "_id").to_lowercase();
            !id.is_empty() && !excluded.contains(&id)
        });
        if !has_remaining {
            return refuse(LAST_ACTIVE_ON_CALL_POLICY_MESSAGE);
        }
    }
    Ok(())
}

/// The two names of the policy an escalation rule or a run belongs to, ID column first.
const POLICY_KEYS: [&str; 2] = ["onCallDutyPolicyId", "onCallDutyPolicy"];
/// How many escalation rules a policy has on the Free plan
/// (`ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN`).
const ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN: u64 = 1;
/// What a Free plan's second rule on a policy is told (`FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE`).
pub const FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE: &str =
    "You can only create one escalation rule in free plan.";
/// Where a create hands the schedules a rule pages the next person in the rotation of
/// (`NEXT_IN_ROTATION_SCHEDULES_KEY`).
const NEXT_IN_ROTATION_SCHEDULES_KEY: &str = "nextInRotationSchedules";

/// A level of an on-call policy (`OnCallDutyPolicyEscalationRuleService`): it belongs to a
/// policy, is the last level unless the create places it, and is named for its level
/// unless the create names it.
struct EscalationRuleHooks {
    billing_enabled: bool,
}

/// An id a create's `miscDataProps` hold: text, or an id on the wire (`readMiscDataId`).
fn misc_data_id(entry: &Value) -> Option<String> {
    let text = match entry {
        Value::String(text) => text.as_str(),
        Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            map.get("value")?.as_str()?
        }
        _ => return None,
    };
    let text = js::trim(text);
    (!text.is_empty()).then(|| text.to_string())
}

/// The schedules whose next person in the rotation a new rule pages, as the create hands
/// them over, each once (`readNextInRotationScheduleIds`): refused unless they are a list of
/// ids.
fn next_in_rotation_schedule_ids(
    misc_data_props: &Map<String, Value>,
) -> Result<Vec<String>, DbError> {
    let list = match misc_data_props.get(NEXT_IN_ROTATION_SCHEDULES_KEY) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => {
            return refuse(format!(
                "{NEXT_IN_ROTATION_SCHEDULES_KEY} must be a list of on-call schedule ids."
            ))
        }
    };
    let mut ids: Vec<String> = Vec::new();
    for entry in list {
        let Some(id) = misc_data_id(entry).filter(|id| is_uuid(id)) else {
            let shown = match entry {
                Value::Object(map)
                    if map.get("_type").and_then(Value::as_str) == Some("ObjectID") =>
                {
                    map.get("value").cloned().unwrap_or(Value::Null)
                }
                other => other.clone(),
            };
            return refuse(format!(
                "{NEXT_IN_ROTATION_SCHEDULES_KEY} must be a list of on-call schedule ids. {shown} is not one."
            ));
        };
        let id = id.to_lowercase();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// The name a rule gets from its level: "Level 1" for the first rule of a policy
/// (`getDefaultEscalationRuleName`).
fn default_escalation_rule_name(level: u64) -> String {
    format!("Level {}", level.max(1))
}

/// Whether `data` names its rule: a name that is more than white space.
fn is_named(data: &PgRow) -> bool {
    match data.get("name") {
        Some(Value::String(name)) => !js::trim(name.as_str()).is_empty(),
        _ => is_set(data, "name"),
    }
}

#[async_trait]
impl ModelHooks for EscalationRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // base: ProjectReferencesService.onBeforeCreate, in PgService's shared layer.
        let Some(policy_id) = read_consistent(&create_by.data, &POLICY_KEYS, "On-Call Policy")?
        else {
            return refuse("Pick the on-call policy this escalation rule belongs to.");
        };
        stamp(&mut create_by.data, &POLICY_KEYS, Some(&policy_id));
        next_in_rotation_schedule_ids(&create_by.misc_data_props)?;
        read_misc_id_list(&create_by.misc_data_props, "users", "user")?;
        read_misc_id_list(&create_by.misc_data_props, "teams", "team")?;
        read_misc_id_list(
            &create_by.misc_data_props,
            "onCallSchedules",
            "on-call schedule",
        )?;
        let root = InteractionProps::root();

        // On the Free plan, an on-call policy may only have one escalation rule.
        if self.billing_enabled && create_by.props.current_plan == Some(PlanType::Free) {
            let mut query = object([("onCallDutyPolicyId", json!(policy_id))]);
            if let Some(project_id) = create_by.data.get("projectId").filter(|id| !id.is_null()) {
                query.insert("projectId".to_string(), project_id.clone());
            }
            let rules = ctx
                .service
                .count_by(ctx.table, query, None, &root, false)
                .await?;
            if rules.count + 1 > ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN {
                return refuse(FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE);
            }
        }

        // The last level unless the create places it (ContiguousOrder.getAppendOrder).
        if !is_set(&create_by.data, "order") {
            let mut list = object([
                ("onCallDutyPolicyId", json!(policy_id)),
                ("order", json!({"_type": "NotNull"})),
            ]);
            if let Some(project_id) =
                project_of(&create_by.data, create_by.props.tenant_id.as_deref())
            {
                list.insert("projectId".to_string(), json!(project_id));
            }
            let select = object([("_id", json!(true)), ("order", json!(true))]);
            let sort = object([("order", json!("DESC"))]);
            let last = ctx
                .service
                .find_by(
                    ctx.table,
                    list,
                    Some(&select),
                    Some(&sort),
                    0,
                    1,
                    &root,
                    false,
                )
                .await?;
            let last_order = last
                .rows
                .first()
                .and_then(|row| row.get("order"))
                .and_then(Value::as_f64)
                .filter(|order| order.is_finite() && *order >= 1.0);
            let order = last_order.map_or(1.0, |order| order.floor() + 1.0);
            create_by
                .data
                .insert("order".to_string(), json!(order as i64));
        }

        // Named for its level unless the create names it.
        if !is_named(&create_by.data) {
            let order = create_by.data.get("order").cloned().unwrap_or(Value::Null);
            let query = object([
                ("onCallDutyPolicyId", json!(policy_id)),
                ("order", json!({"_type": "LessThan", "value": order})),
            ]);
            let before = ctx
                .service
                .count_by(ctx.table, query, None, &root, false)
                .await?;
            create_by.data.insert(
                "name".to_string(),
                json!(default_escalation_rule_name(before.count + 1)),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    /// Creates join rows for `users`, `teams`, `onCallSchedules`, and `nextInRotationSchedules`
    /// handed over in `miscDataProps` (`#14414` Finding 1).
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(rule_id) = created.get("_id").and_then(read_id) else {
            return Ok(created);
        };
        let Some(project_id) = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
        else {
            return Ok(created);
        };
        let Some(policy_id) = created
            .get("onCallDutyPolicyId")
            .and_then(read_id)
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get("onCallDutyPolicyId")
                    .and_then(read_id)
            })
        else {
            return Ok(created);
        };

        let misc = &on_create.create_by.misc_data_props;
        let users = read_misc_id_list(misc, "users", "user").unwrap_or_default();
        let teams = read_misc_id_list(misc, "teams", "team").unwrap_or_default();
        let schedules =
            read_misc_id_list(misc, "onCallSchedules", "on-call schedule").unwrap_or_default();
        let next_in_rotation = next_in_rotation_schedule_ids(misc).unwrap_or_default();

        let root = InteractionProps::root();
        let actor_id = on_create.create_by.props.user_id.as_deref();

        if !users.is_empty() {
            if let Ok(tbl) = table("OnCallDutyPolicyEscalationRuleUser") {
                for user_id in users {
                    let mut data = object([
                        ("projectId", json!(project_id)),
                        ("onCallDutyPolicyId", json!(policy_id)),
                        ("onCallDutyPolicyEscalationRuleId", json!(rule_id)),
                        ("userId", json!(user_id)),
                    ]);
                    if let Some(uid) = actor_id {
                        data.insert("createdByUserId".to_string(), json!(uid));
                    }
                    let _ = ctx.service.create(tbl, data, &root, Vec::new()).await;
                }
            }
        }

        if !teams.is_empty() {
            if let Ok(tbl) = table("OnCallDutyPolicyEscalationRuleTeam") {
                for team_id in teams {
                    let mut data = object([
                        ("projectId", json!(project_id)),
                        ("onCallDutyPolicyId", json!(policy_id)),
                        ("onCallDutyPolicyEscalationRuleId", json!(rule_id)),
                        ("teamId", json!(team_id)),
                    ]);
                    if let Some(uid) = actor_id {
                        data.insert("createdByUserId".to_string(), json!(uid));
                    }
                    let _ = ctx.service.create(tbl, data, &root, Vec::new()).await;
                }
            }
        }

        if !schedules.is_empty() || !next_in_rotation.is_empty() {
            if let Ok(tbl) = table("OnCallDutyPolicyEscalationRuleSchedule") {
                for schedule_id in schedules {
                    let mut data = object([
                        ("projectId", json!(project_id)),
                        ("onCallDutyPolicyId", json!(policy_id)),
                        ("onCallDutyPolicyEscalationRuleId", json!(rule_id)),
                        ("onCallDutyPolicyScheduleId", json!(schedule_id)),
                        ("pageNextInRotation", json!(false)),
                    ]);
                    if let Some(uid) = actor_id {
                        data.insert("createdByUserId".to_string(), json!(uid));
                    }
                    let _ = ctx.service.create(tbl, data, &root, Vec::new()).await;
                }
                for schedule_id in next_in_rotation {
                    let mut data = object([
                        ("projectId", json!(project_id)),
                        ("onCallDutyPolicyId", json!(policy_id)),
                        ("onCallDutyPolicyEscalationRuleId", json!(rule_id)),
                        ("onCallDutyPolicyScheduleId", json!(schedule_id)),
                        ("pageNextInRotation", json!(true)),
                    ]);
                    if let Some(uid) = actor_id {
                        data.insert("createdByUserId".to_string(), json!(uid));
                    }
                    let _ = ctx.service.create(tbl, data, &root, Vec::new()).await;
                }
            }
        }

        Ok(created)
    }
}

// ============================================================================
// ScheduleHooks (`OnCallDutyPolicySchedule`): firstLayerUsers (#14414 F1) &
// timezone wall-clock preservation (#14417 F5)
// ============================================================================

const SCHEDULE_FIRST_LAYER_USERS_KEY: &str = "firstLayerUsers";
const SCHEDULE_FIRST_LAYER_ROTATION_KEY: &str = "firstLayerRotation";
const VALID_ROTATION_INTERVAL_TYPES: [&str; 5] = ["Hour", "Day", "Week", "Month", "Year"];

fn default_first_layer_rotation() -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": "Week",
            "intervalCount": {
                "_type": "PositiveNumber",
                "value": 1
            }
        }
    })
}

fn read_first_layer_rotation(misc: &Map<String, Value>) -> Result<Value, DbError> {
    let Some(raw) = misc.get(SCHEDULE_FIRST_LAYER_ROTATION_KEY) else {
        return Ok(default_first_layer_rotation());
    };
    if raw.is_null() {
        return Ok(default_first_layer_rotation());
    }
    let invalid = || {
        refuse(format!(
            "{SCHEDULE_FIRST_LAYER_ROTATION_KEY} must be a rotation: how many hours, days, weeks, months or years each turn lasts."
        ))
    };
    let Some(obj) = raw.as_object() else {
        return invalid();
    };
    let inner = obj.get("value").and_then(Value::as_object).unwrap_or(obj);
    let interval_type = inner
        .get("intervalType")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !VALID_ROTATION_INTERVAL_TYPES.contains(&interval_type) {
        return invalid();
    }
    let count_val = inner.get("intervalCount");
    let count = match count_val {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::Object(m)) => m.get("value").and_then(Value::as_i64),
        _ => None,
    };
    let Some(count) = count.filter(|&c| c >= 1) else {
        return invalid();
    };
    Ok(json!({
        "_type": "Recurring",
        "value": {
            "intervalType": interval_type,
            "intervalCount": {
                "_type": "PositiveNumber",
                "value": count
            }
        }
    }))
}

#[derive(Debug, Clone)]
struct ScheduleTimezoneChangeCarryForward {
    entries: Vec<(Uuid, Tz, Tz)>,
}

struct ScheduleHooks {
    postgres: Option<PgPool>,
}

/// The on-call user groups that followed the schedules a delete takes away.
#[derive(Debug, Clone)]
struct UserGroupsOfDeletedSchedules(Vec<Uuid>);

#[async_trait]
impl ModelHooks for ScheduleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let _rotation = read_first_layer_rotation(&create_by.misc_data_props)?;
        let users = read_misc_id_list(
            &create_by.misc_data_props,
            SCHEDULE_FIRST_LAYER_USERS_KEY,
            "user",
        )?;
        if !users.is_empty() && !create_by.props.is_root && !create_by.props.is_master_admin {
            if let Some(project_id) =
                project_of(&create_by.data, create_by.props.tenant_id.as_deref())
            {
                let mut layer_placeholder = Map::new();
                layer_placeholder.insert("projectId".to_string(), json!(project_id));
                layer_placeholder.insert(
                    "onCallDutyPolicyScheduleId".to_string(),
                    json!(RULE_RBAC_PLACEHOLDER_ID),
                );
                layer_placeholder.insert("name".to_string(), json!("Layer 1"));
                layer_placeholder.insert("order".to_string(), json!(1));
                let layer_table = table("OnCallDutyPolicyScheduleLayer")?;
                ctx.service.rbac().check_create_permission(
                    layer_table,
                    &layer_placeholder,
                    &create_by.props,
                    Vec::new(),
                )?;
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let users = read_misc_id_list(
            &on_create.create_by.misc_data_props,
            SCHEDULE_FIRST_LAYER_USERS_KEY,
            "user",
        )
        .unwrap_or_default();
        if users.is_empty() {
            return Ok(created);
        }
        let rotation = read_first_layer_rotation(&on_create.create_by.misc_data_props)
            .unwrap_or_else(|_| default_first_layer_rotation());
        let Some(schedule_id) = created.get("_id").and_then(read_id) else {
            return Ok(created);
        };
        let Some(project_id) = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
        else {
            return Ok(created);
        };
        let root = InteractionProps::root();
        let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let layer_table = table("OnCallDutyPolicyScheduleLayer")?;
        let mut layer_data = object([
            ("projectId", json!(project_id)),
            ("onCallDutyPolicyScheduleId", json!(schedule_id)),
            ("name", json!("Layer 1")),
            ("order", json!(1)),
            ("startsAt", json!(now_iso)),
            ("handOffTime", json!(now_iso)),
            ("rotation", rotation),
            (
                "restrictionTimes",
                json!({
                    "_type": "RestrictionTimes",
                    "value": {
                        "restrictionType": "None",
                        "dayRestrictionTimes": null,
                        "weeklyRestrictionTimes": []
                    }
                }),
            ),
        ]);
        if let Some(uid) = on_create.create_by.props.user_id.as_deref() {
            layer_data.insert("createdByUserId".to_string(), json!(uid));
        }
        let created_layer = ctx
            .service
            .create(layer_table, layer_data, &root, Vec::new())
            .await?;
        let Some(layer_id) = created_layer.record.get("_id").and_then(read_id) else {
            return Ok(created);
        };

        let layer_user_table = table("OnCallDutyPolicyScheduleLayerUser")?;
        for (idx, user_id) in users.iter().enumerate() {
            let mut lu_data = object([
                ("projectId", json!(project_id)),
                ("onCallDutyPolicyScheduleId", json!(schedule_id)),
                ("onCallDutyPolicyScheduleLayerId", json!(layer_id)),
                ("userId", json!(user_id)),
                ("order", json!((idx + 1) as i64)),
            ]);
            if let Some(uid) = on_create.create_by.props.user_id.as_deref() {
                lu_data.insert("createdByUserId".to_string(), json!(uid));
            }
            let _ = ctx
                .service
                .create(layer_user_table, lu_data, &root, Vec::new())
                .await;
        }

        // Seed initial roster snapshot in Postgres if available.
        if let (Some(ref pool), Ok(sched_uuid), Ok(first_uid)) = (
            &self.postgres,
            Uuid::parse_str(&schedule_id),
            Uuid::parse_str(&users[0]),
        ) {
            let next_uid = users
                .get(1)
                .and_then(|s| Uuid::parse_str(s).ok())
                .or(Some(first_uid));
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicySchedule"
                   SET "currentUserIdOnRoster" = $2,
                       "nextUserIdOnRoster" = $3,
                       "rosterStartAt" = NOW(),
                       "rosterRefreshDueAt" = NOW(),
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(sched_uuid)
            .bind(first_uid)
            .bind(next_uid)
            .execute(pool)
            .await
            {
                tracing::error!(
                    schedule_id = %sched_uuid,
                    error = %err,
                    "Failed updating initial schedule roster snapshot on layer create"
                );
            }
        }
        Ok(created)
    }

    /// Detects `timezone` changes before update so `on_update_success` can move every saved
    /// layer's wall-clock times (`startsAt`, `handOffTime`, `restrictionTimes`) cleanly into
    /// the new timezone (`#14417` Finding 5).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let Some(new_tz_str) = update_by
            .data
            .get("timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let Ok(new_tz) = new_tz_str.parse::<Tz>() else {
            return Ok(OnUpdate::new(update_by));
        };

        let select = object([("_id", json!(true)), ("timezone", json!(true))]);
        let existing = ctx
            .service
            .find_by(
                ctx.table,
                update_by.query.clone(),
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?;

        let mut entries: Vec<(Uuid, Tz, Tz)> = Vec::new();
        for row in existing.rows {
            let Some(id_str) = row.get("_id").and_then(read_id) else {
                continue;
            };
            let Ok(sched_uuid) = Uuid::parse_str(&id_str) else {
                continue;
            };
            let Some(old_tz_str) = row.get("timezone").and_then(Value::as_str).map(str::trim)
            else {
                continue;
            };
            let Ok(old_tz) = old_tz_str.parse::<Tz>() else {
                continue;
            };
            if old_tz != new_tz {
                entries.push((sched_uuid, old_tz, new_tz));
            }
        }
        if entries.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ScheduleTimezoneChangeCarryForward { entries }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_update
            .carry_forward
            .get::<ScheduleTimezoneChangeCarryForward>()
            .cloned()
        else {
            return Ok(());
        };
        let root = InteractionProps::root();
        let layer_table = table("OnCallDutyPolicyScheduleLayer")?;
        let select = object([
            ("_id", json!(true)),
            ("startsAt", json!(true)),
            ("handOffTime", json!(true)),
            ("restrictionTimes", json!(true)),
        ]);

        for (sched_uuid, old_tz, new_tz) in carried.entries {
            let layers = ctx
                .service
                .find_by(
                    layer_table,
                    object([("onCallDutyPolicyScheduleId", json!(sched_uuid.to_string()))]),
                    Some(&select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root,
                    false,
                )
                .await?;
            for layer in layers.rows {
                let Some(layer_id) = layer
                    .get("_id")
                    .and_then(read_id)
                    .and_then(|s| Uuid::parse_str(&s).ok())
                else {
                    continue;
                };
                let mut patch = Map::new();
                if let Some(starts_at) = layer.get("startsAt").and_then(moment_of) {
                    let moved = move_moment_to_timezone(starts_at, old_tz, new_tz);
                    patch.insert(
                        "startsAt".to_string(),
                        json!(moved.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    );
                }
                if let Some(handoff) = layer.get("handOffTime").and_then(moment_of) {
                    let moved = move_moment_to_timezone(handoff, old_tz, new_tz);
                    patch.insert(
                        "handOffTime".to_string(),
                        json!(moved.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    );
                }
                if let Some(rt) = layer.get("restrictionTimes") {
                    let moved_rt = move_restriction_times_json_to_timezone(rt, old_tz, new_tz);
                    patch.insert("restrictionTimes".to_string(), moved_rt);
                }
                if !patch.is_empty() {
                    if let Err(err) = ctx
                        .service
                        .update_one_by_id(layer_table, layer_id, patch, None, &root)
                        .await
                    {
                        tracing::error!(
                            layer_id = %layer_id,
                            error = %err,
                            "Failed adjusting schedule layer timezone after schedule timezone change"
                        );
                    }
                }
            }
            if let Some(ref pool) = self.postgres {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "OnCallDutyPolicySchedule"
                       SET "rosterRefreshDueAt" = NOW(), "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(sched_uuid)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        schedule_id = %sched_uuid,
                        error = %err,
                        "Failed marking schedule rosterRefreshDueAt after timezone update"
                    );
                }
            }
        }
        Ok(())
    }

    /// The on-call user groups that follow the schedules being deleted:
    /// their links cascade away with the schedules, so they are found now
    /// (Node's onBeforeDelete `findIdsFollowingSchedules`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(ref pool) = self.postgres else {
            return Ok(OnDelete::new(delete_by));
        };
        let select = object([("_id", json!(true))]);
        let schedules: Vec<Uuid> = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?
            .iter()
            .filter_map(|row| row.get("_id").and_then(read_id))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        let groups =
            ou_notifications::workspace_user_groups::groups_following_schedules(pool, &schedules)
                .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(UserGroupsOfDeletedSchedules(groups)),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let Some(ref pool) = self.postgres {
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyScheduleId" = ANY($1)
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(deleted_ids)
            .execute(pool)
            .await
            {
                error!(
                    error = %err,
                    "Failed to close open OnCallDutyPolicyTimeLog stints for deleted schedules"
                );
            }
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyScheduleId" = ANY($1)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(deleted_ids)
            .execute(pool)
            .await
            {
                error!(
                    error = %err,
                    "Failed to soft-delete calendar feeds for deleted schedules"
                );
            }
            for cascade_table in [
                "OnCallDutyPolicyScheduleLayerUser",
                "OnCallDutyPolicyScheduleLayer",
                "OnCallDutyPolicyEscalationRuleSchedule",
            ] {
                if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "{cascade_table}"
                       SET "deletedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "onCallDutyPolicyScheduleId" = ANY($1) AND "deletedAt" IS NULL"#
                )))
                .bind(deleted_ids)
                .execute(pool)
                .await
                {
                    error!(
                        table = cascade_table,
                        error = %err,
                        "Failed to cascade soft-delete child rows for deleted schedules"
                    );
                }
            }
            // The on-call user groups that followed them, found before the
            // delete took their links away, are looked at once they are gone:
            // each keeps the people of the schedules it still follows, and one
            // that followed only these stops being kept in step (Node's
            // onDeleteSuccess `requestSync`).
            if let Some(UserGroupsOfDeletedSchedules(groups)) = on_delete
                .carry_forward
                .take::<UserGroupsOfDeletedSchedules>(
            ) {
                ou_notifications::workspace_user_groups::request_sync_for_groups(pool, &groups)
                    .await;
            }
            if let Err(err) = sqlx::query(
                r#"DELETE FROM "WorkspaceUserGroupOnCallDutyPolicySchedule"
                   WHERE "onCallDutyPolicyScheduleId" = ANY($1)"#,
            )
            .bind(deleted_ids)
            .execute(pool)
            .await
            {
                error!(
                    error = %err,
                    "Failed to unlink WorkspaceUserGroup rows for deleted schedules"
                );
            }
        }
        Ok(())
    }
}

// ============================================================================
// HolidayCalendarHooks & HolidayHooks (#14417 Finding 4)
// ============================================================================

const MAX_HOLIDAY_CALENDARS_PER_PROJECT: u64 = 50;

#[derive(Debug, Clone)]
struct HolidayCalendarLinkChangeCarryForward {
    calendar_ids: Vec<Uuid>,
}

struct HolidayCalendarHooks {
    postgres: Option<PgPool>,
}

#[async_trait]
impl ModelHooks for HolidayCalendarHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = project_of(&create_by.data, create_by.props.tenant_id.as_deref())
        else {
            return refuse("projectId is required");
        };
        let existing = ctx
            .service
            .count_by(
                ctx.table,
                object([("projectId", json!(project_id))]),
                None,
                &InteractionProps::root(),
                false,
            )
            .await?;
        if existing.count >= MAX_HOLIDAY_CALENDARS_PER_PROJECT {
            return refuse(format!(
                "A project can have at most {MAX_HOLIDAY_CALENDARS_PER_PROJECT} holiday calendars."
            ));
        }

        if let Some(raw_url) = create_by
            .data
            .get("calendarUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let (normalized, host) = normalize_external_calendar_link(raw_url)
                .map_err(|e| DbError::BadData(e.to_string()))?;
            create_by
                .data
                .insert("calendarUrl".to_string(), json!(normalized));
            create_by
                .data
                .insert("calendarHost".to_string(), json!(host));
            create_by.data.insert(
                "nextReadAt".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.data.contains_key("calendarUrl") {
            return Ok(OnUpdate::new(update_by));
        }
        let maybe_url = update_by
            .data
            .get("calendarUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let Some(raw_url) = maybe_url {
            let (normalized, host) = normalize_external_calendar_link(&raw_url)
                .map_err(|e| DbError::BadData(e.to_string()))?;
            update_by
                .data
                .insert("calendarUrl".to_string(), json!(normalized));
            update_by
                .data
                .insert("calendarHost".to_string(), json!(host));
            update_by
                .data
                .insert("lastReadError".to_string(), Value::Null);
            update_by
                .data
                .insert("lastReadHttpStatus".to_string(), Value::Null);
            update_by
                .data
                .insert("contentDigest".to_string(), Value::Null);
            update_by.data.insert(
                "nextReadAt".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        } else {
            update_by
                .data
                .insert("calendarUrl".to_string(), Value::Null);
            update_by
                .data
                .insert("calendarHost".to_string(), Value::Null);
            update_by.data.insert("lastReadAt".to_string(), Value::Null);
            update_by
                .data
                .insert("lastReadAttemptAt".to_string(), Value::Null);
            update_by
                .data
                .insert("lastReadError".to_string(), Value::Null);
            update_by
                .data
                .insert("lastReadHttpStatus".to_string(), Value::Null);
            update_by
                .data
                .insert("contentDigest".to_string(), Value::Null);
            update_by.data.insert("nextReadAt".to_string(), Value::Null);
        }

        let matched = ctx
            .service
            .find_by(
                ctx.table,
                update_by.query.clone(),
                Some(&object([("_id", json!(true))])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let calendar_ids: Vec<Uuid> = matched
            .rows
            .iter()
            .filter_map(|r| r.get("_id").and_then(read_id))
            .filter_map(|s| Uuid::parse_str(&s).ok())
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(HolidayCalendarLinkChangeCarryForward { calendar_ids }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_update
            .carry_forward
            .get::<HolidayCalendarLinkChangeCarryForward>()
            .cloned()
        else {
            return Ok(());
        };
        if let Some(ref pool) = self.postgres {
            for cal_id in carried.calendar_ids {
                // Only clear calendar-link-imported holidays; NEVER touch hand-typed ones!
                if let Err(err) = sqlx::query(
                    r#"DELETE FROM "Holiday"
                       WHERE "holidayCalendarId" = $1 AND "isFromCalendarLink" = TRUE"#,
                )
                .bind(cal_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        calendar_id = %cal_id,
                        error = %err,
                        "Failed deleting calendar-link-imported holidays on calendar link change"
                    );
                }
                if let Err(err) =
                    crate::pg::mark_schedules_off_on_holiday_calendars(pool, &[cal_id]).await
                {
                    tracing::error!(
                        calendar_id = %cal_id,
                        error = %err,
                        "Failed marking schedule rosterRefreshDueAt on holiday calendar change"
                    );
                }
            }
        }
        Ok(())
    }
}

fn validate_holiday_dates(starts_on: &str, ends_on: &str) -> Result<(), DbError> {
    let start = NaiveDate::parse_from_str(starts_on.trim(), "%Y-%m-%d").map_err(|_| {
        DbError::BadData("startsOn must be a calendar date (YYYY-MM-DD).".to_string())
    })?;
    let end = NaiveDate::parse_from_str(ends_on.trim(), "%Y-%m-%d").map_err(|_| {
        DbError::BadData("endsOn must be a calendar date (YYYY-MM-DD).".to_string())
    })?;
    if end < start {
        return refuse("endsOn must be on or after startsOn.");
    }
    let span = (end - start).num_days() + 1;
    if span > HOLIDAY_MAX_LENGTH_IN_DAYS {
        return refuse(format!(
            "A holiday can last at most {HOLIDAY_MAX_LENGTH_IN_DAYS} days."
        ));
    }
    Ok(())
}

struct HolidayHooks {
    postgres: Option<PgPool>,
}

impl HolidayHooks {
    async fn notify_schedules(&self, calendar_ids: &[Uuid]) {
        let Some(ref pool) = self.postgres else {
            return;
        };
        if calendar_ids.is_empty() {
            return;
        }
        // The schedules whose layers are off on these calendars (a schedule has no calendar
        // of its own), as Node's `HolidayService.tellCalendarsChanged` finds them.
        if let Err(err) =
            crate::pg::mark_schedules_off_on_holiday_calendars(pool, calendar_ids).await
        {
            tracing::error!(
                error = %err,
                "Failed marking schedules rosterRefreshDueAt on holiday change"
            );
        }
    }
}

#[derive(Debug, Clone)]
struct HolidayCalendarIdsCarryForward {
    calendar_ids: Vec<Uuid>,
}

#[async_trait]
impl ModelHooks for HolidayHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let starts_on = create_by
            .data
            .get("startsOn")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let ends_on = create_by
            .data
            .get("endsOn")
            .and_then(Value::as_str)
            .unwrap_or(&starts_on)
            .trim()
            .to_string();
        validate_holiday_dates(&starts_on, &ends_on)?;
        create_by
            .data
            .insert("startsOn".to_string(), json!(starts_on));
        create_by.data.insert("endsOn".to_string(), json!(ends_on));

        if let Some(cal_id) = create_by.data.get("holidayCalendarId").and_then(read_id) {
            let count = ctx
                .service
                .count_by(
                    ctx.table,
                    object([("holidayCalendarId", json!(cal_id))]),
                    None,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            if count.count >= HOLIDAYS_PER_CALENDAR as u64 {
                return refuse(format!(
                    "A holiday calendar can hold at most {HOLIDAYS_PER_CALENDAR} holidays."
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(cal_uuid) = created
            .get("holidayCalendarId")
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
        {
            self.notify_schedules(&[cal_uuid]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                update_by.query.clone(),
                Some(&object([
                    ("_id", json!(true)),
                    ("holidayCalendarId", json!(true)),
                    ("startsOn", json!(true)),
                    ("endsOn", json!(true)),
                    ("isFromCalendarLink", json!(true)),
                ])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?;

        let mut calendar_ids = Vec::new();
        for row in &rows.rows {
            if !update_by.props.is_root && row.get("isFromCalendarLink") == Some(&Value::Bool(true))
            {
                return refuse(
                    "Holidays synced from a calendar link cannot be edited directly. Update the linked calendar instead.",
                );
            }
            let starts = update_by
                .data
                .get("startsOn")
                .and_then(Value::as_str)
                .or_else(|| row.get("startsOn").and_then(Value::as_str))
                .unwrap_or("");
            let ends = update_by
                .data
                .get("endsOn")
                .and_then(Value::as_str)
                .or_else(|| row.get("endsOn").and_then(Value::as_str))
                .unwrap_or(starts);
            if update_by.data.contains_key("startsOn") || update_by.data.contains_key("endsOn") {
                validate_holiday_dates(starts, ends)?;
            }
            if let Some(cid) = row
                .get("holidayCalendarId")
                .and_then(read_id)
                .and_then(|s| Uuid::parse_str(&s).ok())
            {
                calendar_ids.push(cid);
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(HolidayCalendarIdsCarryForward { calendar_ids }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(carried) = on_update
            .carry_forward
            .get::<HolidayCalendarIdsCarryForward>()
        {
            self.notify_schedules(&carried.calendar_ids).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&object([
                    ("_id", json!(true)),
                    ("holidayCalendarId", json!(true)),
                    ("isFromCalendarLink", json!(true)),
                ])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let mut calendar_ids = Vec::new();
        for row in &rows.rows {
            if !delete_by.props.is_root && row.get("isFromCalendarLink") == Some(&Value::Bool(true))
            {
                return refuse(
                    "Holidays synced from a calendar link cannot be deleted directly. Remove the calendar link or update the linked calendar instead.",
                );
            }
            if let Some(cid) = row
                .get("holidayCalendarId")
                .and_then(read_id)
                .and_then(|s| Uuid::parse_str(&s).ok())
            {
                calendar_ids.push(cid);
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(HolidayCalendarIdsCarryForward { calendar_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(carried) = on_delete
            .carry_forward
            .get::<HolidayCalendarIdsCarryForward>()
        {
            self.notify_schedules(&carried.calendar_ids).await;
        }
        Ok(())
    }
}

// ============================================================================
// EscalationRuleTargetHooks: TimeLog lifecycle + PolicyFeed (#14416 F4, #14397 F4)
// ============================================================================

/// The rows a delete of an escalation rule's people, teams or schedules removes, read before it
/// with what their policy is told of them.
#[derive(Debug, Clone)]
struct DeletedTargetsCarryForward {
    rows: Vec<PgRow>,
}

/// The hooks of an escalation rule's people, teams or schedules: their on-call time logs, and
/// what their policy's feed and channels are told of them ([`rule_entries`]).
struct EscalationRuleTargetHooks {
    kind: RuleTargetKind,
    postgres: Option<PgPool>,
    /// What the policy's feed is written, and its channels told, with.
    feeds: RecordFeeds,
}

impl EscalationRuleTargetHooks {
    /// A row of the table, read as OneUptime with what its policy is told of it.
    async fn read_target(&self, ctx: HookContext<'_>, id: &str) -> Option<RuleTarget> {
        let found = ctx
            .service
            .find_by(
                ctx.table,
                Map::from_iter([("_id".to_string(), json!(id))]),
                Some(&rule_entries::select(self.kind, ctx.table)),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await;
        match found {
            Ok(found) => found
                .rows
                .first()
                .and_then(|row| RuleTarget::of(self.kind, row)),
            Err(err) => {
                error!(error = %err, "An escalation rule's new row could not be read for its policy's feed");
                None
            }
        }
    }

    /// Opens the on-call time logs of whoever the new row pages; for a schedule, whether nobody
    /// is on call in it now.
    async fn open_time_logs(
        &self,
        pool: &PgPool,
        created: &PgRow,
        (proj_id, policy_id, rule_id): (Uuid, Uuid, Uuid),
    ) -> bool {
        let (column, _) = self.kind.columns();
        let Some(target_id) = created
            .get(column)
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
        else {
            return false;
        };
        match self.kind {
            RuleTargetKind::User => {
                open_policy_time_log_if_needed(
                    pool,
                    proj_id,
                    policy_id,
                    Some(rule_id),
                    None,
                    None,
                    target_id,
                )
                .await;
                false
            }
            RuleTargetKind::Team => {
                let members: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "userId" FROM "TeamMember"
                       WHERE "projectId" = $1 AND "teamId" = $2
                         AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
                )
                .bind(proj_id)
                .bind(target_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for uid in members {
                    open_policy_time_log_if_needed(
                        pool,
                        proj_id,
                        policy_id,
                        Some(rule_id),
                        Some(target_id),
                        None,
                        uid,
                    )
                    .await;
                }
                false
            }
            RuleTargetKind::Schedule => {
                let active_user: Option<Uuid> = sqlx::query_scalar(
                    r#"SELECT "currentUserIdOnRoster" FROM "OnCallDutyPolicySchedule"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(target_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .flatten();
                let Some(uid) = active_user else {
                    return true;
                };
                open_policy_time_log_if_needed(
                    pool,
                    proj_id,
                    policy_id,
                    Some(rule_id),
                    None,
                    Some(target_id),
                    uid,
                )
                .await;
                false
            }
        }
    }

    /// Closes the on-call time logs a removed row opened.
    async fn close_time_logs(
        pool: &PgPool,
        kind: RuleTargetKind,
        row: &PgRow,
        (proj_id, policy_id, rule_id): (Uuid, Uuid, Uuid),
    ) {
        let (column, _) = kind.columns();
        let Some(target_id) = row
            .get(column)
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
        else {
            return;
        };
        let (sql, what) = match kind {
            RuleTargetKind::User => (
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "onCallDutyPolicyId" = $2
                     AND "onCallDutyPolicyEscalationRuleId" = $3
                     AND "userId" = $4
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL"#,
                "user",
            ),
            RuleTargetKind::Team => (
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "onCallDutyPolicyId" = $2
                     AND "onCallDutyPolicyEscalationRuleId" = $3
                     AND "teamId" = $4
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL"#,
                "team",
            ),
            RuleTargetKind::Schedule => (
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "onCallDutyPolicyId" = $2
                     AND "onCallDutyPolicyEscalationRuleId" = $3
                     AND "onCallDutyPolicyScheduleId" = $4
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL"#,
                "schedule",
            ),
        };
        if let Err(err) = sqlx::query(sql)
            .bind(proj_id)
            .bind(policy_id)
            .bind(rule_id)
            .bind(target_id)
            .execute(pool)
            .await
        {
            error!(error = %err, "Failed to close time log for removed escalation {what}");
        }
    }
}

/// The project, policy and rule a row of an escalation rule's people, teams or schedules names.
fn rule_of_row(row: &PgRow) -> Option<(Uuid, Uuid, Uuid)> {
    let id = |column: &str| {
        row.get(column)
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
    };
    Some((
        id("projectId")?,
        id("onCallDutyPolicyId")?,
        id("onCallDutyPolicyEscalationRuleId")?,
    ))
}

#[async_trait]
impl ModelHooks for EscalationRuleTargetHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(rule) = rule_of_row(&created) else {
            return Ok(created);
        };
        let is_nobody_on_call = match &self.postgres {
            Some(pool) => self.open_time_logs(pool, &created, rule).await,
            None => false,
        };
        // "Added Ana to the On-Call Policy Payments escalation rule Level 1 with order 1." in
        // its feed, and "Added @ana to on-call policy Payments." in its channels, by whoever
        // added it.
        let Some(id) = created.get("_id").and_then(read_id) else {
            return Ok(created);
        };
        if let Some(target) = self.read_target(ctx, &id).await {
            let author = target
                .created_by_user_id
                .clone()
                .or_else(|| on_create.create_by.props.user_id.clone());
            rule_entries::tell(
                &self.feeds,
                ctx.service,
                &target,
                RuleChange::Added { is_nobody_on_call },
                author,
            )
            .await;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&rule_entries::select(self.kind, ctx.table)),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedTargetsCarryForward { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_delete
            .carry_forward
            .get::<DeletedTargetsCarryForward>()
            .cloned()
        else {
            return Ok(());
        };
        let author = on_delete.delete_by.props.user_id.clone();
        for row in &carried.rows {
            let Some(rule) = rule_of_row(row) else {
                continue;
            };
            if let Some(pool) = &self.postgres {
                Self::close_time_logs(pool, self.kind, row, rule).await;
            }
            if let Some(target) = RuleTarget::of(self.kind, row) {
                rule_entries::tell(
                    &self.feeds,
                    ctx.service,
                    &target,
                    RuleChange::Removed,
                    author.clone(),
                )
                .await;
            }
        }
        Ok(())
    }
}

async fn open_policy_time_log_if_needed(
    pool: &PgPool,
    project_id: Uuid,
    policy_id: Uuid,
    rule_id: Option<Uuid>,
    team_id: Option<Uuid>,
    schedule_id: Option<Uuid>,
    user_id: Uuid,
) {
    let exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "OnCallDutyPolicyTimeLog"
               WHERE "projectId" = $1
                 AND "onCallDutyPolicyId" = $2
                 AND "userId" = $3
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if exists {
        return;
    }
    if let Err(err) = sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (
               "_id", "version", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "teamId", "onCallDutyPolicyScheduleId",
               "userId", "startsAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(team_id)
    .bind(schedule_id)
    .bind(user_id)
    .execute(pool)
    .await
    {
        tracing::error!(
            project_id = %project_id,
            user_id = %user_id,
            error = %err,
            "Failed inserting OnCallDutyPolicyTimeLog entry"
        );
    }
}

// ============================================================================
// NotificationMethodHooks: cascade delete UserNotificationRule (#14414 F8),
// Webhook URL validation & Workspace method provisioning (#14416 F5)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerifiableChannel {
    Email,
    Sms,
    Call,
    WhatsApp,
    Telegram,
}

enum MethodHookKind {
    Standard,
    Verifiable(VerifiableChannel),
    Webhook,
    Workspace {
        workspace_type: &'static str,
        account_id_col: &'static str,
        account_name_col: &'static str,
    },
}

struct NotificationMethodHooks {
    rule_column: &'static str,
    kind: MethodHookKind,
    postgres: Option<PgPool>,
    encryption_secret: String,
    billing_enabled: bool,
}

#[derive(Debug, Clone)]
struct PendingVerificationDispatch {
    channel: VerifiableChannel,
    code: String,
}

const VERIFICATION_CODE_HASH_SCHEME: &str = "v1";
const VERIFICATION_CODE_EXPIRY_MINUTES: i64 = 15;
const TELEGRAM_TOKEN_TIME_LENGTH: usize = 8;

fn generate_six_digit_verification_code() -> String {
    let n: u32 = rand::thread_rng().gen_range(0..1_000_000);
    format!("{n:06}")
}

/// Keyed HMAC-SHA256 digest matching Node's `VerificationCode.hashCode` and
/// `ou_domain_core::users::compute_verification_code_digest` (`#14451` Finding 1).
fn compute_channel_verification_digest(
    encryption_secret: &str,
    item_id: &str,
    code: &str,
) -> String {
    let message: String = [
        VERIFICATION_CODE_HASH_SCHEME,
        &item_id.to_ascii_lowercase(),
        code.trim(),
    ]
    .iter()
    .map(|part| format!("{}:{part}", part.encode_utf16().count()))
    .collect();
    hex::encode(ou_crypto::derive_purpose_key(encryption_secret, &message))
}

fn base36_u64(mut value: u64) -> String {
    let mut digits = Vec::new();
    loop {
        let digit = u32::try_from(value % 36).unwrap_or(0);
        digits.push(char::from_digit(digit, 36).unwrap_or('0'));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// Mints a Telegram linking token matching Node's `TelegramVerificationToken.mint`.
fn mint_telegram_verification_token(now_ms: i64) -> String {
    let issued_at = u64::try_from(now_ms.div_euclid(1_000)).unwrap_or(0);
    let mut random = [0u8; 32];
    rand::thread_rng().fill(&mut random[..]);
    format!(
        "{:0>width$}_{}",
        base36_u64(issued_at),
        URL_SAFE_NO_PAD.encode(random),
        width = TELEGRAM_TOKEN_TIME_LENGTH
    )
}

impl NotificationMethodHooks {
    fn effective_encryption_secret(&self) -> String {
        if !self.encryption_secret.is_empty() {
            return self.encryption_secret.clone();
        }
        EnvSource::from_process_env()
            .ok()
            .and_then(|e| e.encryption_secret())
            .unwrap_or_default()
    }

    async fn dispatch_verification_code(
        &self,
        pool: &PgPool,
        channel: VerifiableChannel,
        code: &str,
        created: &PgRow,
    ) {
        let destination = match channel {
            VerifiableChannel::Email => created.get("email").and_then(Value::as_str),
            VerifiableChannel::Sms | VerifiableChannel::Call | VerifiableChannel::WhatsApp => {
                created.get("phone").and_then(Value::as_str)
            }
            VerifiableChannel::Telegram => return,
        };
        let Some(destination) = destination.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        let project_id = created
            .get("projectId")
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok());
        let user_id = created
            .get("userId")
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok());

        let mut env = EnvSource::from_process_env().unwrap_or_default();
        let enc_secret = self.effective_encryption_secret();
        if !enc_secret.is_empty() && env.encryption_secret().is_none() {
            env.set("ENCRYPTION_SECRET", enc_secret.clone());
        }
        let mut warnings = Vec::new();
        let block_private = env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            self.billing_enabled,
            false,
            &mut warnings,
        );
        let protocol = env
            .get_non_empty("HTTP_PROTOCOL")
            .unwrap_or_else(|| "http".to_string());
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let base_url = format!("{protocol}://{}", host.trim_end_matches('/'));
        let mail_service = {
            let pg_cfg = PgServiceConfig {
                encryption_secret: enc_secret,
                previous_encryption_secret: env.previous_encryption_secret(),
                ..PgServiceConfig::default()
            };
            let pg_service = Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                pg_cfg,
            ));
            let store = Arc::new(PgEmailStore::new(pg_service));
            let transports = Arc::new(ProviderMailTransports::new(
                Arc::new(LocalCacheBackend::new(16)),
                EgressPolicy::new(block_private),
            ));
            let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
                .iter()
                .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
                .collect();
            let env_reading = read_server_email_environment(&values);
            let render_settings = EmailRenderSettings {
                branding: None,
                is_billing_enabled: self.billing_enabled,
                server_support_email: None,
                year: None,
            };
            Arc::new(MailService::new(
                store,
                transports,
                env_reading,
                render_settings,
                format!("{base_url}/admin"),
            ))
        };

        let dispatcher = ChannelDispatcher::new(
            pool.clone(),
            Some(mail_service),
            &env,
            self.billing_enabled,
            base_url,
        );
        let about = NotificationAbout {
            project_id,
            user_id,
            ..NotificationAbout::default()
        };

        let outcome = match channel {
            VerifiableChannel::Email => {
                let envelope = build_channel_verification_email(code);
                dispatcher
                    .send_email(destination, envelope, &about, None)
                    .await
            }
            VerifiableChannel::Sms => {
                let text = build_channel_verification_sms(code);
                dispatcher.send_sms(destination, &text, &about).await
            }
            VerifiableChannel::Call => {
                let (plain, steps) = build_channel_verification_call(code);
                dispatcher
                    .make_call(destination, &plain, &steps, "en", None, &about)
                    .await
            }
            VerifiableChannel::WhatsApp => {
                let wa = build_whatsapp_verification_code(code);
                dispatcher
                    .send_whatsapp(
                        destination,
                        &wa.template_key,
                        &wa.language_code,
                        &wa.body_template,
                        &wa.ordered_param_names,
                        &wa.variables,
                        &wa.preview_text,
                        &about,
                    )
                    .await
            }
            VerifiableChannel::Telegram => return,
        };
        if !outcome.sent {
            warn!(
                channel = ?channel,
                status = %outcome.log_status,
                reason = %outcome.status_message,
                "Best-effort verification code dispatch did not deliver on channel create"
            );
        }
    }
}

fn validate_user_webhook_url(raw: &str) -> Result<String, DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return refuse("Webhook URL is required.");
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        DbError::BadData("Webhook URL must be a valid http:// or https:// URL.".to_string())
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return refuse("Webhook URL must start with http:// or https://.");
    }
    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        return refuse("Webhook URL must include a host.");
    }
    Ok(parsed.to_string())
}

#[async_trait]
impl ModelHooks for NotificationMethodHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let mut pending_dispatch: Option<PendingVerificationDispatch> = None;
        match self.kind {
            MethodHookKind::Standard => {}
            MethodHookKind::Verifiable(channel) => {
                if !create_by.props.is_root {
                    create_by
                        .data
                        .insert("isVerified".to_string(), Value::Bool(false));
                }
                let is_verified = create_by
                    .data
                    .get("isVerified")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let item_id = create_by
                    .data
                    .get("_id")
                    .and_then(read_id)
                    .unwrap_or_else(|| {
                        let id = Uuid::new_v4().to_string();
                        create_by
                            .data
                            .insert("_id".to_string(), Value::String(id.clone()));
                        id
                    });

                match channel {
                    VerifiableChannel::Telegram => {
                        if !is_set(&create_by.data, "verificationCode") {
                            let token =
                                mint_telegram_verification_token(Utc::now().timestamp_millis());
                            create_by
                                .data
                                .insert("verificationCode".to_string(), Value::String(token));
                        }
                    }
                    VerifiableChannel::Email
                    | VerifiableChannel::Sms
                    | VerifiableChannel::Call
                    | VerifiableChannel::WhatsApp => {
                        let secret = self.effective_encryption_secret();
                        if is_verified {
                            if !is_set(&create_by.data, "verificationCode") {
                                let code = generate_six_digit_verification_code();
                                let digest =
                                    compute_channel_verification_digest(&secret, &item_id, &code);
                                create_by
                                    .data
                                    .insert("verificationCode".to_string(), Value::String(digest));
                            }
                        } else {
                            let code = generate_six_digit_verification_code();
                            let digest =
                                compute_channel_verification_digest(&secret, &item_id, &code);
                            let now = Utc::now();
                            let expires_at =
                                now + ChronoDuration::minutes(VERIFICATION_CODE_EXPIRY_MINUTES);
                            create_by
                                .data
                                .insert("verificationCode".to_string(), Value::String(digest));
                            create_by.data.insert(
                                "verificationCodeExpiresAt".to_string(),
                                Value::String(expires_at.to_rfc3339()),
                            );
                            create_by
                                .data
                                .insert("verificationFailedAttempts".to_string(), json!(0));
                            create_by.data.insert(
                                "verificationCodeSentAt".to_string(),
                                Value::String(now.to_rfc3339()),
                            );
                            pending_dispatch = Some(PendingVerificationDispatch { channel, code });
                        }
                    }
                }
            }
            MethodHookKind::Webhook => {
                let raw = create_by
                    .data
                    .get("webhookUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let validated = validate_user_webhook_url(raw)?;
                create_by
                    .data
                    .insert("webhookUrl".to_string(), json!(validated));
            }
            MethodHookKind::Workspace {
                workspace_type,
                account_id_col,
                account_name_col,
            } => {
                let Some(project_id) =
                    project_of(&create_by.data, create_by.props.tenant_id.as_deref())
                else {
                    return refuse("projectId is required");
                };
                let user_id = read_consistent(&create_by.data, &USER_KEYS, "User")?
                    .or(create_by.props.user_id.clone());
                if let Some(ref uid) = user_id {
                    stamp(&mut create_by.data, &USER_KEYS, Some(uid));
                    // Refuse duplicates for (projectId, userId).
                    let dup = ctx
                        .service
                        .count_by(
                            ctx.table,
                            object([("projectId", json!(project_id)), ("userId", json!(uid))]),
                            None,
                            &InteractionProps::root(),
                            false,
                        )
                        .await?;
                    if dup.count > 0 {
                        return refuse(format!(
                            "You already have a {workspace_type} notification method in this project."
                        ));
                    }
                    // Look up WorkspaceUserAuthToken to populate account ID/name if missing.
                    let has_account_id = create_by
                        .data
                        .get(account_id_col)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_account_id {
                        if let (Some(ref pool), Ok(proj_uuid), Ok(user_uuid)) = (
                            &self.postgres,
                            Uuid::parse_str(&project_id),
                            Uuid::parse_str(uid),
                        ) {
                            let token_row: Option<(String, Value)> = sqlx::query_as(
                                r#"SELECT "workspaceUserId", "miscData"
                                   FROM "WorkspaceUserAuthToken"
                                   WHERE "projectId" = $1
                                     AND "userId" = $2
                                     AND "workspaceType" = $3
                                     AND "deletedAt" IS NULL
                                   ORDER BY "updatedAt" DESC
                                   LIMIT 1"#,
                            )
                            .bind(proj_uuid)
                            .bind(user_uuid)
                            .bind(workspace_type)
                            .fetch_optional(pool)
                            .await
                            .ok()
                            .flatten();
                            if let Some((ws_uid, misc)) = token_row {
                                create_by
                                    .data
                                    .insert(account_id_col.to_string(), json!(ws_uid));
                                if !is_set(&create_by.data, account_name_col) {
                                    if let Some(name) = misc
                                        .get("userName")
                                        .or_else(|| misc.get("displayName"))
                                        .or_else(|| misc.get("name"))
                                        .and_then(Value::as_str)
                                    {
                                        create_by
                                            .data
                                            .insert(account_name_col.to_string(), json!(name));
                                    }
                                }
                                create_by
                                    .data
                                    .insert("isVerified".to_string(), Value::Bool(true));
                            } else if !create_by.props.is_root {
                                return refuse(format!(
                                    "Connect your {workspace_type} account in this project first before adding it as a notification method."
                                ));
                            }
                        }
                    } else {
                        create_by
                            .data
                            .insert("isVerified".to_string(), Value::Bool(true));
                    }
                }
            }
        }
        match pending_dispatch {
            Some(dispatch) => Ok(OnCreate::with_carry_forward(
                create_by,
                CarryForward::new(dispatch),
            )),
            None => Ok(OnCreate::new(create_by)),
        }
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(dispatch) = on_create
            .carry_forward
            .take::<PendingVerificationDispatch>()
        {
            if let Some(ref pool) = self.postgres {
                self.dispatch_verification_code(pool, dispatch.channel, &dispatch.code, &created)
                    .await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if matches!(self.kind, MethodHookKind::Webhook) {
            if let Some(raw) = update_by.data.get("webhookUrl").and_then(Value::as_str) {
                let validated = validate_user_webhook_url(raw)?;
                update_by
                    .data
                    .insert("webhookUrl".to_string(), json!(validated));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// Deletes referencing `UserNotificationRule` rows whenever a contact method is deleted
    /// so dangling rules never block zero-rule fallback (`#14414` Finding 8).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&object([("_id", json!(true))])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.get("_id").and_then(read_id))
            .filter_map(|s| Uuid::parse_str(&s).ok())
            .collect();
        if !ids.is_empty() {
            if let Some(ref pool) = self.postgres {
                if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "UserNotificationRule"
                       SET "deletedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "{col}" = ANY($1) AND "deletedAt" IS NULL"#,
                    col = self.rule_column
                )))
                .bind(&ids)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        rule_column = self.rule_column,
                        error = %err,
                        "Failed soft-deleting UserNotificationRule rows for deleted channel"
                    );
                }
            } else if let Ok(rule_table) = table("UserNotificationRule") {
                let id_strs: Vec<String> = ids.iter().map(Uuid::to_string).collect();
                let _ = ctx
                    .service
                    .delete_by(
                        rule_table,
                        DeleteBy::new(
                            object([(
                                self.rule_column,
                                json!({"_type": "Includes", "value": id_strs}),
                            )]),
                            InteractionProps::root(),
                        ),
                    )
                    .await;
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// What a create of a run that names no policy is told, unless it is OneUptime's own direct
/// page (`ON_CALL_POLICY_REQUIRED_MESSAGE`).
pub const ON_CALL_POLICY_REQUIRED_MESSAGE: &str = "On-Call Policy ID is required. To page people, a team or an on-call schedule without an on-call policy, use a workflow's Page Users, Page a Team or Page Whoever Is On Call step.";
/// What a create of a test page's run is told: tests are sent where who may send them and how
/// often are checked (`ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE`).
pub const ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE: &str = "A test page is sent with Send test page or Test this policy, which check who may send it and how often. It can't be created as an execution log.";
/// What a run of an archived policy says (`ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE`).
pub const ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE: &str =
    "Not executed: this on-call policy is archived, so it paged no one. Unarchive it to use it again.";
/// What a run scheduled to page says (`ON_CALL_RUN_SCHEDULED_MESSAGE`).
const ON_CALL_RUN_SCHEDULED_MESSAGE: &str = "Scheduled.";
/// The two names of the person who started a run by hand, ID column first.
const TRIGGERED_BY_KEYS: [&str; 2] = ["triggeredByUserId", "triggeredByUser"];

/// What a run's `onBeforeCreate` hands on to its `onCreateSuccess`: a run of an archived
/// policy is written, saying why it paged no one, and starts no escalation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallRunCreateCarryForward {
    /// The run's policy is archived.
    pub is_policy_archived: bool,
}

/// A run of an on-call policy (`OnCallDutyPolicyExecutionLogService`).
struct RunHooks {
    postgres: Option<PgPool>,
    /// Where the Dashboard is, for the policy's link in its record's feed.
    dashboard_url: DashboardUrl,
    /// Shared cache for remembering failed initial run feed entries (`OnCallRunStartedFeedPending`).
    cache: Option<Arc<dyn CacheBackend>>,
}

impl RunHooks {
    /// What a run written through the records' service tells its record's feed with
    /// ([`crate::paging_feed::runs`]).
    fn feed<'a>(&'a self, ctx: HookContext<'a>) -> Option<PagingFeedDeps<'a>> {
        Some(PagingFeedDeps {
            pool: self.postgres.as_ref()?,
            service: ctx.service,
            dashboard_url: &self.dashboard_url,
            run_messages: None,
            cache: self.cache.as_deref(),
        })
    }
}

/// When paging starts, in Node's words for a run that waits for no hours of its own
/// (`getOnCallPolicyRunWaitingMessage` and `WorkingHours.describeMoment`, in UTC): the day
/// of the week within the week, else the date, with the year when it is another.
fn waiting_message(paging_starts_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let days_ahead = (paging_starts_at.date_naive() - now.date_naive()).num_days();
    let day = if (0..7).contains(&days_ahead) {
        paging_starts_at.format("%a").to_string()
    } else if paging_starts_at.year() == now.year() {
        paging_starts_at.format("%a, %b %-d").to_string()
    } else {
        paging_starts_at.format("%a, %b %-d, %Y").to_string()
    };
    format!(
        "Waiting. Paging starts {day} {} (UTC).",
        paging_starts_at.format("%H:%M")
    )
}

/// Whether `value`, a status or a message, is one Node reads as left out.
fn is_left_out(value: Option<&Value>) -> bool {
    js::is_falsy(value)
}

#[async_trait]
impl ModelHooks for RunHooks {
    /// A run of the policy it names: one that names none is a direct page and a test page is
    /// sent where it is checked, so neither is the caller's to write; a run paging later is
    /// written waiting, every other scheduled; the person who started it by hand is named; and
    /// a run of an archived policy is written as the error it is.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // base: ProjectReferencesService.onBeforeCreate, in PgService's shared layer.
        let is_root = create_by.props.is_root;
        let policy_id = read_consistent(&create_by.data, &POLICY_KEYS, "On-Call Policy")?;
        if !is_root && policy_id.is_none() {
            return refuse(ON_CALL_POLICY_REQUIRED_MESSAGE);
        }
        if !is_root && create_by.data.get("userNotificationEventType") == Some(&json!("Test Page"))
        {
            return refuse(ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE);
        }
        let now = Utc::now();
        let user_id = create_by.props.user_id.clone();
        let data = &mut create_by.data;
        let paging_starts_at = data
            .get("pagingStartsAt")
            .filter(|at| !js::is_falsy(Some(at)))
            .and_then(moment_of)
            .filter(|at| *at > now);
        let waiting = json!("Waiting");
        if let Some(paging_starts_at) = paging_starts_at {
            if data.get("status") != Some(&waiting) {
                data.insert("status".to_string(), waiting);
                data.insert("statusMessage".to_string(), json!(""));
            }
            if is_left_out(data.get("statusMessage")) {
                data.insert(
                    "statusMessage".to_string(),
                    json!(waiting_message(paging_starts_at, now)),
                );
            }
        } else {
            data.remove("pagingStartsAt");
            // Paging now: there is no hold for OneUptime AI to keep either.
            data.remove("aiHoldOutcome");
            if data.get("status") == Some(&waiting) {
                data.insert("status".to_string(), json!("Scheduled"));
                data.insert("statusMessage".to_string(), json!(""));
            }
        }
        if is_left_out(data.get("status")) {
            data.insert("status".to_string(), json!("Scheduled"));
        }
        if is_left_out(data.get("statusMessage")) {
            data.insert(
                "statusMessage".to_string(),
                json!(ON_CALL_RUN_SCHEDULED_MESSAGE),
            );
        }
        if let Some(user_id) = user_id.as_deref() {
            stamp(data, &TRIGGERED_BY_KEYS, Some(user_id));
        }
        data.insert("onCallPolicyExecutionRepeatCount".to_string(), json!(1));
        let is_policy_archived = match policy_id {
            Some(policy_id) => is_policy_archived(ctx, &policy_id).await?,
            None => false,
        };
        if is_policy_archived {
            data.insert("status".to_string(), json!("Error"));
            data.insert(
                "statusMessage".to_string(),
                json!(ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE),
            );
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(OnCallRunCreateCarryForward { is_policy_archived }),
        ))
    }

    /// A policy's run says in its record's feed that it started paging, or that it waits to
    /// (`onCreateSuccess`); an archived policy's run, a direct page and a test page say
    /// nothing as they are created.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let run_id = created
            .get("_id")
            .and_then(read_id)
            .and_then(|id| Uuid::parse_str(&id).ok());
        if let (Some(feed), Some(run_id)) = (self.feed(ctx), run_id) {
            tell_run(feed, run_id, RunFeedNews::Created).await;
        }
        Ok(created)
    }

    /// Each run an update gives a status that is news says in its record's feed how it ended
    /// (`onUpdateSuccess`, `addRunStatusToFeed`).
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let status = on_update
            .update_by
            .data
            .get("status")
            .and_then(Value::as_str);
        if !is_run_status_feed_news(status) {
            return Ok(());
        }
        if let Some(feed) = self.feed(ctx) {
            for run_id in updated_ids {
                tell_run(feed, *run_id, RunFeedNews::StatusWritten).await;
            }
        }
        Ok(())
    }
}

/// Whether the policy `policy_id` is archived, read as OneUptime (`isPolicyArchived`).
async fn is_policy_archived(ctx: HookContext<'_>, policy_id: &str) -> Result<bool, DbError> {
    if !is_uuid(policy_id) {
        return Ok(false);
    }
    let select = object([("isArchived", json!(true))]);
    let found = ctx
        .service
        .find_by(
            table("OnCallDutyPolicy")?,
            object([("_id", json!(policy_id))]),
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .is_some_and(|policy| policy.get("isArchived") == Some(&json!(true))))
}

/// A page of a person by an on-call run (`UserOnCallLogService`).
struct PageHooks {
    undelivered_levels: UndeliveredLevelsRelay,
}

#[async_trait]
impl ModelHooks for PageHooks {
    /// Every page starts Scheduled, and its start runs its rules - except a page merged into
    /// the person's open page from another policy's run, which starts Already Paged and runs
    /// none (`OnCallPageMerge`).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_merged = create_by.data.get("status") == Some(&json!("Already Paged"))
            && is_set(&create_by.data, "mergedIntoUserOnCallLogId");
        if !is_merged {
            create_by
                .data
                .insert("status".to_string(), json!("Scheduled"));
        }
        Ok(OnCreate::new(create_by))
    }

    /// A page's status is its step's in the run's timeline: a page sent, failed, under way,
    /// scheduled, passed on or merged says so on the step that paged the person - but a step
    /// the person passed the page on from stays that way, one that already says what became
    /// of the page (skipped, failed, acknowledged, merged) is not told it was sent, and only a
    /// step that reached its person is passed on. A status no page has is refused.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let Some(status) = data
            .get("status")
            .filter(|status| !js::is_falsy(Some(status)))
        else {
            return Ok(());
        };
        let root = InteractionProps::root();
        let select = object([
            ("_id", json!(true)),
            ("onCallDutyPolicyExecutionLogTimelineId", json!(true)),
        ]);
        let pages = ctx
            .service
            .find_by(
                ctx.table,
                on_update.update_by.query.clone(),
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root,
                false,
            )
            .await?
            .rows;
        let step_status = match status.as_str() {
            Some("Completed") => "Notification Sent",
            Some("Error") => "Error",
            Some("Executing") => "Executing",
            Some("Scheduled" | "Started") => "Started",
            Some("Passed On") => "Passed On",
            Some("Already Paged") => "Already Paged",
            _ => return refuse("Invalid status"),
        };
        let steps = table("OnCallDutyPolicyExecutionLogTimeline")?;
        let step_ids = pages.iter().filter_map(|page| {
            page.get("onCallDutyPolicyExecutionLogTimelineId")
                .and_then(read_id)
                .and_then(|id| Uuid::parse_str(&id).ok())
        });
        for step_id in step_ids {
            let step = ctx
                .service
                .find_by(
                    steps,
                    object([("_id", json!(step_id.to_string()))]),
                    Some(&object([("status", json!(true))])),
                    None,
                    0,
                    1,
                    &root,
                    false,
                )
                .await?;
            let now = step
                .rows
                .first()
                .and_then(|step| step.get("status"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let keeps_its_status = now == "Passed On"
                || (step_status == "Notification Sent"
                    && [
                        "Skipped",
                        "Error",
                        "Successfully Acknowledged",
                        "Already Paged",
                    ]
                    .contains(&now))
                || (step_status == "Passed On"
                    && ["Skipped", "Error", "Successfully Acknowledged"].contains(&now));
            if keeps_its_status {
                continue;
            }
            let mut written = object([("status", json!(step_status))]);
            if let Some(message) = data.get("statusMessage") {
                written.insert("statusMessage".to_string(), message.clone());
            }
            ctx.service
                .update_one_by_id(steps, step_id, written, None, &root)
                .await?;
        }
        // A page that has sent all it was going to - a text reported undelivered while its
        // call was still to come, say, and then the call failed too - may leave its level with
        // no page that can reach anybody.
        if matches!(status.as_str(), Some("Completed" | "Error")) {
            self.undelivered_levels
                .check_in_background(updated_ids.to_vec());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_run_says_when_paging_starts_as_node_does() {
        let at = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .map(|at| at.with_timezone(&Utc))
                .unwrap_or_default()
        };
        let now = at("2026-12-13T16:00:00Z");
        assert_eq!(
            waiting_message(at("2026-12-13T16:30:00Z"), now),
            "Waiting. Paging starts Sun 16:30 (UTC)."
        );
        assert_eq!(
            waiting_message(at("2026-12-19T09:05:00Z"), now),
            "Waiting. Paging starts Sat 09:05 (UTC)."
        );
        assert_eq!(
            waiting_message(at("2026-12-20T09:05:00Z"), now),
            "Waiting. Paging starts Sun, Dec 20 09:05 (UTC)."
        );
        assert_eq!(
            waiting_message(at("2027-01-04T09:05:00Z"), now),
            "Waiting. Paging starts Mon, Jan 4, 2027 09:05 (UTC)."
        );
    }
    use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};

    #[test]
    fn a_rule_s_next_in_rotation_schedules_are_a_list_of_ids() {
        let props = |value: Value| object([(NEXT_IN_ROTATION_SCHEDULES_KEY, value)]);
        const ID: &str = "6F1B8C2E-3d4a-4b5c-8d6e-7f8091a2b3c4";
        assert_eq!(next_in_rotation_schedule_ids(&Map::new()), Ok(vec![]));
        assert_eq!(
            next_in_rotation_schedule_ids(&props(Value::Null)),
            Ok(vec![])
        );
        assert_eq!(
            next_in_rotation_schedule_ids(&props(
                json!([ID, {"_type": "ObjectID", "value": ID.to_lowercase()}, format!(" {ID} ")])
            )),
            Ok(vec![ID.to_lowercase()])
        );
        assert_eq!(
            next_in_rotation_schedule_ids(&props(json!(ID))),
            Err(DbError::BadData(
                "nextInRotationSchedules must be a list of on-call schedule ids.".to_string()
            ))
        );
        for (entry, shown) in [
            (json!("nope"), "\"nope\""),
            (json!({"_type": "ObjectID", "value": "nope"}), "\"nope\""),
            (json!({"_type": "ObjectID", "value": 7}), "7"),
            (json!(""), "\"\""),
            (json!(7), "7"),
            (
                json!({"_id": ID}),
                "{\"_id\":\"6F1B8C2E-3d4a-4b5c-8d6e-7f8091a2b3c4\"}",
            ),
        ] {
            assert_eq!(
                next_in_rotation_schedule_ids(&props(json!([entry]))),
                Err(DbError::BadData(format!("nextInRotationSchedules must be a list of on-call schedule ids. {shown} is not one."))),
            );
        }
        assert_eq!(default_escalation_rule_name(0), "Level 1");
        assert_eq!(default_escalation_rule_name(3), "Level 3");
    }

    #[tokio::test]
    async fn a_policy_s_feed_starts_before_it_is_written() -> Result<(), Box<dyn std::error::Error>>
    {
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let ctx = HookContext {
            service: &service,
            table: super::super::table("OnCallDutyPolicy")?,
        };
        let before = Utc::now();
        let on_create = PolicyHooks {
            postgres: None,
            feeds: RecordFeeds::default(),
        }
        .on_before_create(ctx, CreateBy::new(Map::new(), InteractionProps::root()))
        .await?;
        let carried = on_create
            .carry_forward
            .get::<OnCallDutyPolicyCreateCarryForward>()
            .ok_or("nothing carried forward")?;
        assert!(before <= carried.feed_starts_at && carried.feed_starts_at <= Utc::now());
        assert!(!carried.page_for_every_new_incident_and_alert);
        Ok(())
    }

    #[tokio::test]
    async fn policy_hooks_create_localized_catch_all_rules_and_enforce_validation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let executor = Arc::new(InMemoryPgExecutor::new());
        let mut hooks = PgHookRegistry::new();
        hooks.register(
            "OnCallDutyPolicy",
            Arc::new(PolicyHooks {
                postgres: None,
                feeds: RecordFeeds::default(),
            }),
        )?;
        let cfg = PgServiceConfig {
            hooks,
            ..Default::default()
        };
        let service = PgService::new(Arc::clone(&executor) as Arc<dyn ou_db_pg::PgExecutor>, cfg);

        let policy_table = super::super::table("OnCallDutyPolicy")?;
        let ctx = HookContext {
            service: &service,
            table: policy_table,
        };

        // Invalid boolean value in miscDataProps is refused.
        let mut bad_create = CreateBy::new(Map::new(), InteractionProps::root());
        bad_create.misc_data_props.insert(
            "pageForEveryNewIncidentAndAlert".to_string(),
            json!("maybe"),
        );
        assert!(matches!(
            PolicyHooks {
            postgres: None,
            feeds: RecordFeeds::default(),
        }
                .on_before_create(ctx, bad_create)
                .await,
            Err(DbError::BadData(msg)) if msg.contains("must be true or false")
        ));

        // Non-root caller lacking CreateIncidentOnCallRule / CreateAlertOnCallRule is refused.
        let project_id = Uuid::new_v4().to_string();
        let mut access_map = std::collections::HashMap::new();
        access_map.insert(
            project_id.clone(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission {
                    permission: "ReadOnCallDutyPolicy".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: Some(ou_db_pg::PermissionScope::All),
                    team_id: None,
                    team_name: None,
                }],
                is_sso_sign_in_awaited: false,
            },
        );
        let limited_props = InteractionProps {
            tenant_id: Some(project_id.clone()),
            user_id: Some(Uuid::new_v4().to_string()),
            user_tenant_access_permission: access_map,
            ..Default::default()
        };
        let mut limited_data = Map::new();
        limited_data.insert("projectId".to_string(), Value::String(project_id.clone()));
        let mut limited_create = CreateBy::new(limited_data, limited_props);
        limited_create
            .misc_data_props
            .insert("pageForEveryNewIncidentAndAlert".to_string(), json!(true));
        assert!(matches!(
            PolicyHooks {
                postgres: None,
                feeds: RecordFeeds::default(),
            }
            .on_before_create(ctx, limited_create)
            .await,
            Err(DbError::NotAuthorized(_))
        ));

        // Long policy name truncates cleanly to <= 100 chars with ellipsis.
        let long_name = "A".repeat(120);
        let en_translator = ServerTranslator::for_reader(Some("en"));
        let built = build_catch_all_rule_name(
            en_translator,
            "Page {{policy}} for every incident",
            &long_name,
        );
        assert!(built.chars().count() <= MAX_RULE_NAME_CHARS);
        assert!(built.contains('…'));

        // Root create with pageForEveryNewIncidentAndAlert=true creates both catch-all rules.
        let policy_id = Uuid::new_v4().to_string();
        let mut create_data = Map::new();
        create_data.insert("projectId".to_string(), Value::String(project_id.clone()));
        create_data.insert("name".to_string(), json!("Primary On-Call"));
        let mut create_by = CreateBy::new(create_data.clone(), InteractionProps::root());
        create_by
            .misc_data_props
            .insert("pageForEveryNewIncidentAndAlert".to_string(), json!(true));
        create_by
            .misc_data_props
            .insert("everyNewEventRulesLanguage".to_string(), json!("fr"));
        let mut on_create = PolicyHooks {
            postgres: None,
            feeds: RecordFeeds::default(),
        }
        .on_before_create(ctx, create_by)
        .await?;
        let mut created = create_data;
        created.insert("_id".to_string(), Value::String(policy_id.clone()));
        executor.seed_row("OnCallDutyPolicy", created.clone());
        PolicyHooks {
            postgres: None,
            feeds: RecordFeeds::default(),
        }
        .on_create_success(ctx, &mut on_create, created)
        .await?;

        let inc_rules = executor.all_rows("IncidentOnCallRule");
        let alert_rules = executor.all_rows("AlertOnCallRule");
        assert_eq!(inc_rules.len(), 1);
        assert_eq!(alert_rules.len(), 1);
        assert_eq!(inc_rules[0].get("isEnabled"), Some(&Value::Bool(true)));
        assert_eq!(alert_rules[0].get("isEnabled"), Some(&Value::Bool(true)));
        Ok(())
    }
}
