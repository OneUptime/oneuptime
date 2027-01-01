//! The hooks of on-call duty's models.

use super::escalation_rule_entries::{
    self as rule_entries, RuleChange, RuleTarget, RuleTargetKind,
};
use super::{
    columns, find_rows, id_of, in_the_background, invalidate_on_duty_policies_projects, is_set,
    is_uuid, moment_of, object, project_of, read, refuse, table, whole_number, IncidentsHookDeps,
    LIMIT_PER_PROJECT,
};
use crate::live_notifications::{
    normalize_external_calendar_link, HOLIDAYS_PER_CALENDAR, HOLIDAY_MAX_LENGTH_IN_DAYS,
};
use crate::paging_feed::effects::refresh_run_message;
use crate::paging_feed::run_text::is_run_status_feed_news;
use crate::paging_feed::runs::tell_run;
use crate::paging_feed::{PagingFeedDeps, RunFeedNews};
use crate::pg::{rotation_of, PgOnCallStore};
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
    POLICY_DELETED_STOPPED_MESSAGE,
};
use crate::policy_runs::page_endings::PAGE_POLICY_DELETED_MESSAGE;
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::policy_runs::run_wait::{PagingHold, WaitsFor};
use crate::policy_runs::schedule_roster::{
    refresh_schedule_roster_and_bump_shift_config, ScheduleChangeTellerRelay,
};
use crate::policy_runs::undelivered_level::UndeliveredLevelsRelay;
use crate::schedule_math::{
    move_moment_to_timezone, move_restriction_times_json_to_timezone, parse_timezone, step_rotation,
};
use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, DurationRound, NaiveDate, SecondsFormat, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::{each_once, EnvSource};
use ou_db_pg::hooks::create_limit::ProjectCountLimit;
use ou_db_pg::query::validate_uuid;
use ou_db_pg::relation_id::{read as read_id, read_consistent, stamp};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessaging, WorkspaceRecord, WorkspaceType,
};
use ou_db_pg::{
    announce_insert, announce_update, project_reference_table,
    validate_references_belong_to_project, CarryForward, CreateBy, DatabaseRequestType, DbError,
    DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks, MovedRow, OnCreate,
    OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType,
    ProjectScopedReference, SqlxPgExecutor, UpdateBy,
};
use ou_i18n::{to_supported_language, ServerTranslator};
use ou_model_hooks::js;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::record_follow_up;
use ou_model_hooks::resource_defaults::read_rotation_of_new_layer;
use ou_model_hooks::resource_rules::{apply_rules_to_new_resource, ruled_resource};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::server_email_environment;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::telephony_config::code_not_sent_message;
use ou_tz::Tz;
use ou_workers::user_notifications::{ChannelDispatcher, VerifiedMethod};
use rand::Rng as _;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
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
    let target_hooks = |kind| EscalationRuleTargetHooks {
        kind,
        postgres: deps.postgres.clone(),
        feeds: deps.feeds(),
        cache: deps.cache.clone(),
        teller: deps.schedule_change_teller.clone(),
        dashboard_url: deps.dashboard_url.clone(),
        encryption_secret: deps.encryption_secret.clone(),
        previous_encryption_secret: deps.previous_encryption_secret.clone(),
    };
    registry.register(
        "OnCallDutyPolicy",
        Arc::new(PolicyHooks {
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
        }),
    )?;
    registry.register_additional(
        "OnCallDutyPolicy",
        Arc::new(InServiceHooks {
            postgres: deps.postgres.clone(),
            schedules: target_hooks(RuleTargetKind::Schedule),
        }),
    )?;
    registry.register(
        "OnCallDutyPolicyEscalationRule",
        Arc::new(EscalationRuleHooks {
            billing_enabled: deps.billing_enabled,
            postgres: deps.postgres.clone(),
            cache: deps.cache.clone(),
        }),
    )?;
    registry.register(
        "OnCallDutyPolicySchedule",
        Arc::new(ScheduleHooks {
            postgres: deps.postgres.clone(),
            schedules: target_hooks(RuleTargetKind::Schedule),
        }),
    )?;
    registry.register_additional(
        "OnCallDutyPolicySchedule",
        Arc::new(OnCallHoursHooks {
            postgres: deps.postgres.clone(),
            schedules: target_hooks(RuleTargetKind::Schedule),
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
        registry.register(tbl, Arc::new(target_hooks(target_kind)))?;
    }
    for (tbl, rule_col, method_kind) in [
        (
            "UserEmail",
            Some("userEmailId"),
            MethodHookKind::Verifiable(VerifiableChannel::Email),
        ),
        (
            "UserSMS",
            Some("userSmsId"),
            MethodHookKind::Verifiable(VerifiableChannel::Sms),
        ),
        (
            "UserCall",
            Some("userCallId"),
            MethodHookKind::Verifiable(VerifiableChannel::Call),
        ),
        (
            "UserWhatsApp",
            Some("userWhatsAppId"),
            MethodHookKind::Verifiable(VerifiableChannel::WhatsApp),
        ),
        (
            "UserTelegram",
            Some("userTelegramId"),
            MethodHookKind::Verifiable(VerifiableChannel::Telegram),
        ),
        (
            "UserIncomingCallNumber",
            None,
            MethodHookKind::Verifiable(VerifiableChannel::IncomingCallNumber),
        ),
        ("UserPush", Some("userPushId"), MethodHookKind::Standard),
        (
            "UserWebhook",
            Some("userWebhookId"),
            MethodHookKind::Webhook,
        ),
        (
            "UserSlack",
            Some("userSlackId"),
            MethodHookKind::Workspace {
                workspace_type: WorkspaceType::Slack,
                account_id_col: "slackUserId",
                account_name_col: "slackUserName",
            },
        ),
        (
            "UserMicrosoftTeams",
            Some("userMicrosoftTeamsId"),
            MethodHookKind::Workspace {
                workspace_type: WorkspaceType::MicrosoftTeams,
                account_id_col: "microsoftTeamsUserId",
                account_name_col: "microsoftTeamsUserName",
            },
        ),
        (
            "UserMattermost",
            Some("userMattermostId"),
            MethodHookKind::Workspace {
                workspace_type: WorkspaceType::Mattermost,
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
                workspace_messaging: Arc::new(deps.workspace_messaging.clone()),
                encryption_secret: deps.encryption_secret.clone(),
                billing_enabled: deps.billing_enabled,
                teller: deps.schedule_change_teller.clone(),
                cache: deps.cache.clone(),
            }),
        )?;
    }
    registry.register(
        "OnCallDutyPolicyExecutionLog",
        Arc::new(RunHooks {
            postgres: deps.postgres.clone(),
            dashboard_url: deps.dashboard_url.clone(),
            workspace_messaging: Arc::new(deps.workspace_messaging.clone()),
            cache: deps.cache.clone(),
            run_starter: deps.run_starter.clone(),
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
        ids.push(id.to_lowercase());
    }
    Ok(each_once(ids))
}

impl PolicyHooks {
    /// Its project's enabled label rules, then its owner rules, applied to the policy just
    /// created (`OnCallDutyPolicyService.applyLabelAndOwnerRules`). Never fails the create: what
    /// goes wrong is logged, and left to do.
    async fn apply_label_and_owner_rules(
        &self,
        ctx: HookContext<'_>,
        on_create: &OnCreate,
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
                let applied = apply_rules_to_new_resource(
                    pool,
                    ctx.service,
                    &self.feeds.dashboard_url,
                    kind,
                    project,
                    policy,
                )
                .await;
                if let Err(error) = applied {
                    on_create.steps_left.leave_unless_refused(&error);
                }
            }
            None => error!(
                project_id,
                policy_id,
                "Error applying on-call policy rules: the database is not reachable from this process"
            ),
        }
    }

    /// Adds the rules that page a new policy for every new incident and alert, when its create
    /// asked for them (`addEveryNewEventRules`). What goes wrong is logged.
    async fn add_every_new_event_rules(
        ctx: HookContext<'_>,
        on_create: &OnCreate,
        created: &PgRow,
        (policy_id, project_id): (&str, &str),
    ) {
        let Some(carried) = on_create
            .carry_forward
            .get::<OnCallDutyPolicyCreateCarryForward>()
            .copied()
        else {
            return;
        };
        if !carried.page_for_every_new_incident_and_alert {
            return;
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

        let translator = ServerTranslator::plain(language);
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
            data.insert("projectId".to_string(), json!(project_id));
            data.insert("name".to_string(), Value::String(rule_name));
            data.insert("description".to_string(), Value::String(rule_desc));
            data.insert("isEnabled".to_string(), Value::Bool(true));
            data.insert("onCallDutyPolicies".to_string(), json!([policy_id]));
            let creator = on_create.create_by.props.on_behalf_of();
            if let Err(err) = ctx
                .service
                .create(rule_table, data, &creator, Vec::new())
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

        if let Some(responders) = FirstResponders::read(&create_by.misc_data_props)? {
            responders.check(ctx, &create_by).await?;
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

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        // Hold workspace messages in the INSERT transaction itself (before `make_creator_owner_or_undo`
        // writes the creator's owner row for Owned-scoped callers, matching Incident/Alert/Monitor).
        let create_by = &on_create.create_by;
        if let (Some(policy_id), Some(project_id)) = (
            create_by.data.get("_id").and_then(read_id),
            project_of(&create_by.data, create_by.props.tenant_id.as_deref()),
        ) {
            let record = WorkspaceRecord::new(
                &project_id,
                WorkspaceEventType::OnCallDutyPolicy,
                &policy_id,
            );
            on_create.job = record_follow_up::hold_job(&record);
        }
        Ok(())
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
        self.apply_label_and_owner_rules(ctx, on_create, &project_id, &policy_id)
            .await;
        // Its "On-Call Policy Created" entry, in Node's words: its name, description and labels
        // (`OnCallDutyPolicyService.onCreateSuccess`). Its channels hear it from the follow-up job.
        self.feeds
            .write_created(ctx.service, &record, &on_create.create_by.props)
            .await;
        Ok(created)
    }

    async fn after_create_owners(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        let Some(policy_id) = created.get("_id").and_then(read_id) else {
            return;
        };
        let Some(project_id) = project_of(created, on_create.create_by.props.tenant_id.as_deref())
        else {
            return;
        };
        // Its first level, then what runs it: its creator owns it by now, and may see and add to
        // no other policies than their own.
        let ids = (policy_id.as_str(), project_id.as_str());
        let create_by = &on_create.create_by;
        if let Ok(Some(responders)) = FirstResponders::read(&create_by.misc_data_props) {
            responders.add_first_level(ctx, ids, &create_by.props).await;
        }
        Self::add_every_new_event_rules(ctx, on_create, created, ids).await;
        if on_create.create_by.caller_holds_follow_up {
            return;
        }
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
        if let Some(pool) = &self.postgres {
            let policies: Vec<Uuid> = deleting
                .iter()
                .filter_map(|policy| Uuid::parse_str(&id_of(policy, "_id")).ok())
                .collect();
            let kept = crate::policy_runs::page_endings::keep_what_was_sent(pool, &policies).await;
            if let Err(error) = kept {
                error!(%error, "Could not keep what the pages of a deleted on-call policy sent; the policies that left somebody to them send it again");
            }
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let Some(ref pool) = self.postgres {
            // 1. Close all open OnCallDutyPolicyTimeLog stints for the deleted policies. Their
            //    rows are gone by now: only the IDs tell which they were.
            match sqlx::query_scalar::<_, Uuid>(
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyId" = ANY($1)
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
            )
            .bind(deleted_ids)
            .fetch_all(pool)
            .await
            {
                Ok(ended) => {
                    ctx.service
                        .announce_update("OnCallDutyPolicyTimeLog", &ended, &["endsAt"])
                        .await;
                }
                Err(err) => error!(
                    error = %err,
                    "Failed to end open OnCallDutyPolicyTimeLog stints for deleted policies"
                ),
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
                       "statusMessage" = $2,
                       "acknowledgementTimeoutStartedAt" = NULL,
                       "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyId" = ANY($1)
                     AND "status" IN ('Scheduled', 'Started', 'Executing', 'Waiting')
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
            )
            .bind(deleted_ids)
            .bind(POLICY_DELETED_STOPPED_MESSAGE)
            .fetch_all(pool)
            .await;

            match stopped_runs {
                Ok(run_ids) if !run_ids.is_empty() => {
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "UserOnCallLog"
                           SET "status" = 'Completed',
                               "statusMessage" = $2,
                               "updatedAt" = NOW()
                           WHERE "onCallDutyPolicyExecutionLogId" = ANY($1)
                             AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(&run_ids)
                    .bind(PAGE_POLICY_DELETED_MESSAGE)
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
const FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE: &str =
    "You can only create one escalation rule in free plan.";
/// Where a create hands the schedules a rule pages the next person in the rotation of
/// (`NEXT_IN_ROTATION_SCHEDULES_KEY`).
const NEXT_IN_ROTATION_SCHEDULES_KEY: &str = "nextInRotationSchedules";

/// A level of an on-call policy (`OnCallDutyPolicyEscalationRuleService`): it belongs to a
/// policy, is the last level unless the create places it, and is named for its level
/// unless the create names it.
struct EscalationRuleHooks {
    billing_enabled: bool,
    postgres: Option<PgPool>,
    cache: Option<Arc<dyn CacheBackend>>,
}

/// Carried from `EscalationRuleHooks::on_before_delete` to `on_delete_success` so
/// `OnDutyPoliciesCache` is invalidated for every affected project.
#[derive(Debug, Clone)]
struct DeletedEscalationRulesCarryForward {
    project_ids: Vec<String>,
}

/// Records `order` on active runs currently positioned on `rule_id` before the rule is deleted
/// (`OnCallDutyPolicyExecutionLogService.recordPlaceOfRunsOnRule`, issue `#9036`, `A4-T2-08`).
async fn record_place_of_runs_on_rule(pool: &PgPool, rule_id: Uuid, order: i64) {
    let Ok(order_i32) = i32::try_from(order) else {
        return;
    };
    if let Err(err) = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "lastExecutedEscalationRuleOrder" = $2,
               "updatedAt" = NOW()
           WHERE "lastExecutedEscalationRuleId" = $1
             AND "status" IN ('Executing', 'Started', 'Scheduled')
             AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(order_i32)
    .execute(pool)
    .await
    {
        error!(
            rule_id = %rule_id,
            order = order_i32,
            error = %err,
            "Failed recording place of active runs on escalation rule before delete"
        );
    }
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

/// Validates every target ID (`users`, `teams`, `onCallSchedules`, `nextInRotationSchedules`)
/// before the parent `OnCallDutyPolicyEscalationRule` row is inserted so a refused target never
/// leaves a partial escalation level behind.
#[allow(clippy::too_many_arguments)]
async fn check_escalation_rule_targets(
    ctx: HookContext<'_>,
    child_table_name: &str,
    id_column: &str,
    project_id: &str,
    policy_id: &str,
    placeholder_rule_id: &str,
    ids: &[String],
    page_next_in_rotation: Option<bool>,
    caller_props: &InteractionProps,
) -> Result<(), DbError> {
    if ids.is_empty() {
        return Ok(());
    }
    let child_tbl = table(child_table_name)?;
    let actor_id = caller_props.user_id.as_deref();
    let ref_col = project_reference_table(child_table_name).and_then(|ref_tbl| {
        ref_tbl
            .columns
            .iter()
            .find(|col| col.id_column == Some(id_column) || col.column == id_column)
    });
    let mut scoped_refs = Vec::with_capacity(ids.len());

    for id in ids {
        let mut perm_row = object([
            ("projectId", json!(project_id)),
            ("onCallDutyPolicyId", json!(policy_id)),
            (
                "onCallDutyPolicyEscalationRuleId",
                json!(placeholder_rule_id),
            ),
            (id_column, json!(id)),
        ]);
        if let Some(next_in_rotation) = page_next_in_rotation {
            perm_row.insert("pageNextInRotation".to_string(), json!(next_in_rotation));
        }
        if let Some(uid) = actor_id {
            perm_row.insert("createdByUserId".to_string(), json!(uid));
        }
        ctx.service.rbac().check_create_permission(
            child_tbl,
            &perm_row,
            caller_props,
            Vec::new(),
        )?;
        ctx.service
            .check_create_scope_of(child_tbl, &perm_row, caller_props, None)
            .await?;

        let named_row = object([
            ("projectId", json!(project_id)),
            ("onCallDutyPolicyId", json!(policy_id)),
            (id_column, json!(id)),
        ]);
        ctx.service
            .check_named_records_of(child_tbl, &named_row, caller_props)
            .await?;

        if let Some(col) = ref_col {
            scoped_refs.push(ProjectScopedReference::new(
                col.model_name,
                id.as_str(),
                col.target,
            ));
        }
    }

    if !scoped_refs.is_empty() {
        validate_references_belong_to_project(
            ctx.service,
            Some(project_id),
            &scoped_refs,
            Some(&child_tbl.record_in_sentence()),
        )
        .await?;
    }
    Ok(())
}

async fn create_escalation_rule_targets(
    ctx: HookContext<'_>,
    (project_id, policy_id, rule_id): (&str, &str, &str),
    (users, teams, schedules, next_in_rotation): (&[String], &[String], &[String], &[String]),
    caller_props: &InteractionProps,
) -> Result<(), DbError> {
    let actor_id = caller_props.user_id.as_deref();
    let base_row = |id_column: &str, target_id: &str| {
        let mut data = object([
            ("projectId", json!(project_id)),
            ("onCallDutyPolicyId", json!(policy_id)),
            ("onCallDutyPolicyEscalationRuleId", json!(rule_id)),
            (id_column, json!(target_id)),
        ]);
        if let Some(uid) = actor_id {
            data.insert("createdByUserId".to_string(), json!(uid));
        }
        data
    };

    if !users.is_empty() {
        let tbl = table("OnCallDutyPolicyEscalationRuleUser")?;
        for user_id in users {
            ctx.service
                .create(tbl, base_row("userId", user_id), caller_props, Vec::new())
                .await?;
        }
    }

    if !teams.is_empty() {
        let tbl = table("OnCallDutyPolicyEscalationRuleTeam")?;
        for team_id in teams {
            ctx.service
                .create(tbl, base_row("teamId", team_id), caller_props, Vec::new())
                .await?;
        }
    }

    if !schedules.is_empty() || !next_in_rotation.is_empty() {
        let tbl = table("OnCallDutyPolicyEscalationRuleSchedule")?;
        for (list, next_in_rotation_flag) in [(schedules, false), (next_in_rotation, true)] {
            for schedule_id in list {
                let mut data = base_row("onCallDutyPolicyScheduleId", schedule_id);
                data.insert(
                    "pageNextInRotation".to_string(),
                    json!(next_in_rotation_flag),
                );
                ctx.service
                    .create(tbl, data, caller_props, Vec::new())
                    .await?;
            }
        }
    }

    Ok(())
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
            if let Some(project_id) =
                project_of(&create_by.data, create_by.props.tenant_id.as_deref())
            {
                ProjectCountLimit::new(
                    "free-plan-escalation-rules",
                    validate_uuid(&project_id)?,
                    ctx.table,
                    ALLOWED_ESCALATION_RULES_PER_POLICY_IN_FREE_PLAN,
                    FREE_PLAN_ESCALATION_RULE_LIMIT_MESSAGE,
                )
                .among("onCallDutyPolicyId", json!(policy_id))
                .hold(ctx, &mut create_by)
                .await?;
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

    /// Validates all `users`, `teams`, `onCallSchedules`, and `nextInRotationSchedules` named in
    /// `miscDataProps` before the escalation rule row is inserted, so a refused member/team/
    /// schedule never leaves an orphan rule behind.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let misc = &on_create.create_by.misc_data_props;
        let users = read_misc_id_list(misc, "users", "user")?;
        let teams = read_misc_id_list(misc, "teams", "team")?;
        let schedules = read_misc_id_list(misc, "onCallSchedules", "on-call schedule")?;
        let next_in_rotation = next_in_rotation_schedule_ids(misc)?;
        if users.is_empty()
            && teams.is_empty()
            && schedules.is_empty()
            && next_in_rotation.is_empty()
        {
            return Ok(());
        }

        let Some(project_id) = project_of(
            &on_create.create_by.data,
            on_create.create_by.props.tenant_id.as_deref(),
        ) else {
            return Ok(());
        };
        let Some(policy_id) = on_create
            .create_by
            .data
            .get("onCallDutyPolicyId")
            .and_then(read_id)
        else {
            return Ok(());
        };
        let caller_props = &on_create.create_by.props;
        let placeholder_rule_id = Uuid::new_v4().to_string();

        check_escalation_rule_targets(
            ctx,
            "OnCallDutyPolicyEscalationRuleUser",
            "userId",
            &project_id,
            &policy_id,
            &placeholder_rule_id,
            &users,
            None,
            caller_props,
        )
        .await?;
        check_escalation_rule_targets(
            ctx,
            "OnCallDutyPolicyEscalationRuleTeam",
            "teamId",
            &project_id,
            &policy_id,
            &placeholder_rule_id,
            &teams,
            None,
            caller_props,
        )
        .await?;
        check_escalation_rule_targets(
            ctx,
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
            &project_id,
            &policy_id,
            &placeholder_rule_id,
            &schedules,
            Some(false),
            caller_props,
        )
        .await?;
        check_escalation_rule_targets(
            ctx,
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
            &project_id,
            &policy_id,
            &placeholder_rule_id,
            &next_in_rotation,
            Some(true),
            caller_props,
        )
        .await
    }

    /// Creates join rows for `users`, `teams`, `onCallSchedules`, and `nextInRotationSchedules`
    /// handed over in `miscDataProps` (`#14414` Finding 1). If adding any child fails after the
    /// rule row was written (for example due to a concurrent delete), the newly created rule is
    /// removed so no partial level is left behind.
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
        let caller_props = &on_create.create_by.props;

        if let Err(err) = create_escalation_rule_targets(
            ctx,
            (&project_id, &policy_id, &rule_id),
            (&users, &teams, &schedules, &next_in_rotation),
            caller_props,
        )
        .await
        {
            if let Ok(rule_uuid) = Uuid::parse_str(&rule_id) {
                if let Err(cleanup_err) = ctx
                    .service
                    .delete_by(
                        ctx.table,
                        DeleteBy::by_id(rule_uuid, InteractionProps::root()),
                    )
                    .await
                {
                    error!(
                        rule_id = %rule_id,
                        project_id = %project_id,
                        error = %cleanup_err,
                        "Failed removing newly created escalation rule after child target refusal"
                    );
                }
            }
            return Err(err);
        }

        Ok(created)
    }

    /// Before deleting an escalation rule (`OnCallDutyPolicyEscalationRuleService.onBeforeDelete`,
    /// `A4-T2-08`): enforces single-ID delete for non-root callers, pins the delete to the matched
    /// rows, records the rule's order on active runs (`recordPlaceOfRunsOnRule`), and soft-deletes
    /// child User/Team/Schedule rows through `PgService` so their hooks close time logs, refresh
    /// schedule rosters, and record policy feed entries.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && !delete_by.query.contains_key("_id") {
            return refuse("Name the escalation rule to delete by its ID.");
        }

        let select = columns(&["_id", "order", "onCallDutyPolicyId", "projectId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        if !delete_by.props.is_root {
            if rows.len() > 1 {
                return refuse("Delete one escalation rule at a time.");
            }
            if rows.is_empty() {
                return refuse(
                    "This escalation rule no longer exists. Reload the page to see the current rules.",
                );
            }
        }

        let mut root_props = InteractionProps::root();
        root_props.user_id = delete_by.props.user_id.clone();

        let mut project_ids = Vec::new();
        for row in &rows {
            let rule_id_str = id_of(row, "_id");
            let project_id_str = id_of(row, "projectId");
            if !project_id_str.is_empty() && !project_ids.contains(&project_id_str) {
                project_ids.push(project_id_str.clone());
            }
            if let (Some(pool), Ok(rule_uuid), Some(order)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&rule_id_str),
                whole_number(row.get("order")),
            ) {
                record_place_of_runs_on_rule(pool, rule_uuid, order).await;
            }
            if !rule_id_str.is_empty() && !project_id_str.is_empty() {
                let child_query = object([
                    ("onCallDutyPolicyEscalationRuleId", json!(&rule_id_str)),
                    ("projectId", json!(&project_id_str)),
                ]);
                for child_table in [
                    "OnCallDutyPolicyEscalationRuleSchedule",
                    "OnCallDutyPolicyEscalationRuleUser",
                    "OnCallDutyPolicyEscalationRuleTeam",
                ] {
                    let tbl = table(child_table)?;
                    let mut child_delete = DeleteBy::new(child_query.clone(), root_props.clone());
                    child_delete.limit = LIMIT_PER_PROJECT;
                    ctx.service.delete_by(tbl, child_delete).await?;
                }
            }
        }

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedEscalationRulesCarryForward { project_ids }),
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
        let mut projects = on_delete
            .carry_forward
            .take::<DeletedEscalationRulesCarryForward>()
            .map(|c| c.project_ids)
            .unwrap_or_default();
        if let Some(tenant) = on_delete.delete_by.props.tenant_id.as_deref() {
            projects.push(tenant.to_string());
        }
        invalidate_on_duty_policies_projects(self.cache.as_ref(), &projects).await;
        Ok(())
    }

    /// Has the kept answers to "who is on duty" dropped (`invalidateOnDutyPolicies`). This
    /// server keeps none; a server of an earlier version on the same Valkey, in the middle of an
    /// upgrade, does.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let mut projects: Vec<String> = Vec::new();
        if let Some(tenant) = on_update.update_by.props.tenant_id.as_deref() {
            projects.push(tenant.to_string());
        } else if let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            match sqlx::query_scalar::<_, Uuid>(
                r#"SELECT DISTINCT "projectId"
                   FROM "OnCallDutyPolicyEscalationRule"
                   WHERE "_id" = ANY($1)"#,
            )
            .bind(updated_ids)
            .fetch_all(pool)
            .await
            {
                Ok(ids) => projects.extend(ids.into_iter().map(|id| id.to_string())),
                Err(err) => tracing::error!(
                    error = %err,
                    "Could not read the projects of the updated escalation rules"
                ),
            }
        }
        invalidate_on_duty_policies_projects(self.cache.as_ref(), &projects).await;
        Ok(())
    }

    /// As [`on_update_success`](Self::on_update_success), for rules put in another order.
    async fn on_move_in_list_success(
        &self,
        _ctx: HookContext<'_>,
        row: &PgRow,
        _changed_rows: &[MovedRow],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        invalidate_on_duty_policies_projects(
            self.cache.as_ref(),
            project_of(row, props.tenant_id.as_deref()),
        )
        .await;
        Ok(())
    }
}

mod already_paged;
mod first_responders;
mod holiday_calendar_access;
mod in_service;
mod methods_and_runs;
mod on_call_hours;
mod schedules_and_holidays;

use first_responders::{are_in_project, FirstResponders};
pub(crate) use holiday_calendar_access::check_holiday_calendar_access;
pub use holiday_calendar_access::HOLIDAY_CALENDAR_CHANGE_REFUSAL;
use in_service::InServiceHooks;
pub(crate) use methods_and_runs::waiting_message;
use methods_and_runs::*;
pub use methods_and_runs::{
    OnCallRunCreateCarryForward, ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE,
    ON_CALL_POLICY_REQUIRED_MESSAGE, ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE,
};
use on_call_hours::OnCallHoursHooks;
pub(crate) use schedules_and_holidays::open_policy_time_log_if_needed;
use schedules_and_holidays::*;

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
        let en_translator = ServerTranslator::plain(Some("en"));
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
        create_data.insert("name".to_string(), json!("Primary (EU)"));
        let mut create_by = CreateBy::new(create_data.clone(), InteractionProps::root());
        create_by
            .misc_data_props
            .insert("pageForEveryNewIncidentAndAlert".to_string(), json!(true));
        create_by
            .misc_data_props
            .insert("everyNewEventRulesLanguage".to_string(), json!("ar"));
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
        .after_create_owners(ctx, &mut on_create, &created)
        .await;

        let inc_rules = executor.all_rows("IncidentOnCallRule");
        let alert_rules = executor.all_rows("AlertOnCallRule");
        assert_eq!(inc_rules.len(), 1);
        assert_eq!(alert_rules.len(), 1);
        assert_eq!(inc_rules[0].get("isEnabled"), Some(&Value::Bool(true)));
        assert_eq!(alert_rules[0].get("isEnabled"), Some(&Value::Bool(true)));
        // Their names are the team's to edit: they hold the policy's name as it is.
        assert_eq!(inc_rules[0]["name"], "استدعاء Primary (EU) لكل حادثة");
        assert_eq!(alert_rules[0]["name"], "استدعاء Primary (EU) لكل تنبيه");
        Ok(())
    }

    #[test]
    fn many_people_of_a_request_are_read_in_a_time_in_line_with_their_number() -> Result<(), DbError>
    {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[10].to_uppercase()]].concat());
        let sent = Map::from_iter([("users".to_string(), twice)]);
        assert_eq!(read_misc_id_list(&sent, "users", "user")?, ids);
        Ok(())
    }
}
