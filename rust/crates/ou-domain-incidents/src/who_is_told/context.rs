//! What every monitor of a project shares, read once (`WhoIsToldService.readProjectContext`):
//! the project's channels, its policies, severities and statuses, and whether it has on-call
//! rules - as a resolve for breaks only reads them: no workspace rule or workflow.

use super::model::{channels_switched_off, Channel, Channels, RepeatPolicy};
use super::people::is_push_turned_off;
use crate::state::{DomainError, IncidentsDomainState};
use ou_config::EnvSource;
use ou_notifications::project_telephony::own_telephony;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// How many rows of a kind are read for a project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// What a resolve reads of the server it runs on.
#[derive(Debug, Clone, Default)]
pub struct ServerSettings {
    /// OneUptime Cloud (`IsBillingEnabled`): SMS and calls are paid from the project's
    /// balance, and what the server can send is not asked.
    pub is_billing_enabled: bool,
    /// The server's environment: its email and Twilio settings, when they are set there.
    pub env: EnvSource,
    /// Whether a page reaches a custom channel now (Node's `CustomChannelEdition.isActive`,
    /// [`ou_db_pg::enterprise_features::custom_channels_are_active`]): while it does not, no
    /// custom channel is anybody's way to be reached, as no page reaches one (#15174).
    pub custom_channels_are_active: bool,
}

/// A severity of the project, in its order (`IncidentSeverity`, `AlertSeverity`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Severity {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// What the project's records share for every monitor (`ProjectContext`, the part a resolve
/// for breaks only reads).
#[derive(Debug, Clone, Default)]
pub struct ProjectContext {
    /// The project.
    pub project_id: Uuid,
    /// The channels everything goes out by.
    pub channels: Channels,
    /// The channels the project switched off, and push while the server has it off.
    pub channels_off: Vec<Channel>,
    /// Whether a page no rule covers goes to what the fallback picks
    /// (`!disableOnCallNotificationFallback`).
    pub is_fallback_enabled: bool,
    /// The project's incident severities, in order.
    pub incident_severities: Vec<Severity>,
    /// The project's alert severities, in order.
    pub alert_severities: Vec<Severity>,
    /// The project's monitor statuses' names, by id.
    pub status_names: HashMap<String, String>,
    /// Every policy of the project, archived too, by id: its name.
    pub policy_names: HashMap<String, String>,
    /// How each policy that repeats does, by id.
    pub policy_repeat_settings: HashMap<String, RepeatPolicy>,
    /// An on-call policy in service: with none, a monitor that pages nobody is sent to the
    /// on-call guided setup (#7369).
    pub project_has_on_call_policies: bool,
    /// Enabled incident on-call rules.
    pub project_has_incident_on_call_rules: bool,
    /// Enabled alert on-call rules - or alert episode on-call rules, while an alert grouping
    /// rule opens episodes for them (#12124).
    pub project_has_alert_on_call_rules: bool,
}

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Who is told could not read {what}: {error}"))
}

/// How many times a policy starts again after its last level (`getOnCallPolicyRepeatsAllowed`):
/// none while repeat is off; else its number of times, never below 0.
pub fn repeats_allowed(is_enabled: Option<bool>, times: Option<i64>) -> i64 {
    if is_enabled != Some(true) {
        return 0;
    }
    times.filter(|times| *times > 0).unwrap_or(0)
}

/// The project's policies by name, every one of them, how each that repeats does, and whether
/// one is in service - not archived (`readPolicies`).
async fn read_policies(
    pool: &PgPool,
    project: Uuid,
) -> Result<(HashMap<String, String>, HashMap<String, RepeatPolicy>, bool), DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "isArchived", "repeatPolicyIfNoOneAcknowledges",
                  "repeatPolicyIfNoOneAcknowledgesNoOfTimes"
           FROM "OnCallDutyPolicy"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the on-call policies"))?;
    let mut names = HashMap::new();
    let mut repeats = HashMap::new();
    let mut has_policy_in_service = false;
    for row in &rows {
        let Some(id) = row
            .try_get::<Option<String>, _>("id")
            .ok()
            .flatten()
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let name = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let is_archived = row
            .try_get::<Option<bool>, _>("isArchived")
            .ok()
            .flatten()
            .unwrap_or(false);
        has_policy_in_service = has_policy_in_service || !is_archived;
        let repeats_on = row
            .try_get::<Option<bool>, _>("repeatPolicyIfNoOneAcknowledges")
            .ok()
            .flatten();
        if repeats_on == Some(true) {
            let times = row
                .try_get::<Option<i32>, _>("repeatPolicyIfNoOneAcknowledgesNoOfTimes")
                .ok()
                .flatten()
                .map(i64::from);
            let repeat_times = repeats_allowed(repeats_on, times);
            repeats.insert(
                id.clone(),
                RepeatPolicy {
                    is_enabled: true,
                    repeat_times,
                    is_broken: repeat_times <= 0,
                },
            );
        }
        names.insert(id, name);
    }
    Ok((names, repeats, has_policy_in_service))
}

/// A project's severities of one kind, in order (`readIncidentSeverities`,
/// `readAlertSeverities`).
pub(crate) async fn read_severities(
    pool: &PgPool,
    table: &str,
    project: Uuid,
) -> Result<Vec<Severity>, DomainError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"::text AS "id", "name", "isArchived"
           FROM "{table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC
           LIMIT $2"#
    )))
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the severities"))?;
    Ok(rows
        .iter()
        .map(|row| Severity {
            id: row
                .try_get::<Option<String>, _>("id")
                .ok()
                .flatten()
                .unwrap_or_default(),
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            is_archived: row
                .try_get::<Option<bool>, _>("isArchived")
                .ok()
                .flatten()
                .unwrap_or(false),
        })
        .collect())
}

/// The project's monitor statuses' names, by id (`readStatuses`).
async fn read_status_names(
    pool: &PgPool,
    project: Uuid,
) -> Result<HashMap<String, String>, DomainError> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id"::text, "name" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the monitor statuses"))?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| (id, name.unwrap_or_default()))
        .collect())
}

/// Whether the project has an enabled rule in `table` (`hasEnabled`).
async fn has_enabled(pool: &PgPool, table: &str, project: Uuid) -> Result<bool, DomainError> {
    sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS (SELECT 1 FROM "{table}"
                          WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL)"#
    )))
    .bind(project)
    .fetch_one(pool)
    .await
    .map_err(failed("the on-call rules"))
}

/// The project's columns a resolve reads.
#[derive(Debug, Clone, Default)]
struct ProjectRow {
    is_sms_on: Option<bool>,
    is_call_on: Option<bool>,
    is_whatsapp_on: Option<bool>,
    is_telegram_on: Option<bool>,
    disables_fallback: Option<bool>,
    balance_in_usd_cents: Option<i64>,
    is_auto_recharge_on: Option<bool>,
}

async fn read_project(pool: &PgPool, project: Uuid) -> Result<Option<ProjectRow>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "enableSmsNotifications", "enableCallNotifications",
                  "enableWhatsAppNotifications", "enableTelegramNotifications",
                  "disableOnCallNotificationFallback", "smsOrCallCurrentBalanceInUSDCents",
                  "enableAutoRechargeSmsOrCallBalance"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(failed("the project"))?;
    Ok(row.map(|row| {
        let flag = |column: &str| row.try_get::<Option<bool>, _>(column).ok().flatten();
        ProjectRow {
            is_sms_on: flag("enableSmsNotifications"),
            is_call_on: flag("enableCallNotifications"),
            is_whatsapp_on: flag("enableWhatsAppNotifications"),
            is_telegram_on: flag("enableTelegramNotifications"),
            disables_fallback: flag("disableOnCallNotificationFallback"),
            balance_in_usd_cents: row
                .try_get::<Option<i32>, _>("smsOrCallCurrentBalanceInUSDCents")
                .ok()
                .flatten()
                .map(i64::from),
            is_auto_recharge_on: flag("enableAutoRechargeSmsOrCallBalance"),
        }
    }))
}

/// The channels (`readChannels`): the project's switches, its own phone accounts, its balance
/// on OneUptime Cloud, and on a self-hosted server what the server can send.
///
/// Email is read as Setup Health reads it, the settings' fingerprint and all; SMS and calls as
/// this server's outage notifications read them (`server_sending_states`), which take what the
/// server remembers of its sends as it is: the Rust server marks none of it with the settings
/// it was learned with.
async fn read_channels(
    pool: &PgPool,
    state: &IncidentsDomainState,
    server: &ServerSettings,
    project: Uuid,
    row: Option<&ProjectRow>,
) -> Result<Channels, DomainError> {
    let previous_secret = server.env.previous_encryption_secret();
    let has_own = |is_call: bool| {
        let previous = previous_secret.as_deref();
        async move {
            let own = own_telephony(pool, project, is_call, &state.encryption_secret, previous);
            let own = own
                .await
                .map_err(failed("the project's own phone accounts"))?;
            Ok::<_, DomainError>(own.is_some())
        }
    };
    let mut channels = Channels {
        is_billing_enabled: server.is_billing_enabled,
        is_sms_on: row.and_then(|row| row.is_sms_on) != Some(false),
        is_call_on: row.and_then(|row| row.is_call_on) != Some(false),
        is_whatsapp_on: row.and_then(|row| row.is_whatsapp_on) != Some(false),
        is_telegram_on: row.and_then(|row| row.is_telegram_on) != Some(false),
        has_own_twilio_for_sms: has_own(false).await?,
        has_own_twilio_for_calls: has_own(true).await?,
        balance_in_usd_cents: None,
        is_auto_recharge_on: None,
        is_push_off: is_push_turned_off(pool).await,
        server_can_send_email: None,
        server_can_send_sms: None,
        server_can_call: None,
    };
    if server.is_billing_enabled {
        channels.balance_in_usd_cents =
            Some(row.and_then(|row| row.balance_in_usd_cents).unwrap_or(0));
        channels.is_auto_recharge_on =
            Some(row.and_then(|row| row.is_auto_recharge_on).unwrap_or(false));
        return Ok(channels);
    }
    channels.server_can_send_email = crate::setup_health::read_server_can_send_email(
        pool,
        false,
        &server.env,
        &state.encryption_secret,
    )
    .await;
    match ou_workers::executors::server_sending_states::read_server_sending_states(
        pool,
        &server.env,
    )
    .await
    {
        Ok(states) => {
            channels.server_can_send_sms = Some(states.sms.can_send_now());
            channels.server_can_call = Some(states.call.can_send_now());
        }
        Err(error) => {
            tracing::debug!("Who is told could not read what the server can send: {error}");
        }
    }
    Ok(channels)
}

/// What every monitor of `project` shares, read once (`readProjectContext`).
pub async fn read_project_context(
    pool: &PgPool,
    state: &IncidentsDomainState,
    server: &ServerSettings,
    project: Uuid,
) -> Result<ProjectContext, DomainError> {
    let row = read_project(pool, project).await?;
    let channels = read_channels(pool, state, server, project, row.as_ref()).await?;
    let (policy_names, policy_repeat_settings, project_has_on_call_policies) =
        read_policies(pool, project).await?;
    // Alert episode on-call rules page alerts too, while a grouping rule opens episodes for
    // them (#12124). Grouping rules that cannot be read are none.
    let opens_alert_episodes = has_enabled(pool, "AlertGroupingRule", project)
        .await
        .unwrap_or_else(|error| {
            tracing::debug!("Who is told could not read the alert grouping rules: {error}");
            false
        });
    let has_alert_episode_rules = opens_alert_episodes
        && has_enabled(pool, "AlertEpisodeOnCallRule", project)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(
                    "Who is told could not read the alert episode on-call rules: {error}"
                );
                false
            });
    let mut channels_off = channels_switched_off(&channels);
    if channels.is_push_off {
        channels_off.push(Channel::Push);
    }
    Ok(ProjectContext {
        project_id: project,
        channels_off,
        channels,
        is_fallback_enabled: row.as_ref().and_then(|row| row.disables_fallback) != Some(true),
        incident_severities: read_severities(pool, "IncidentSeverity", project).await?,
        alert_severities: read_severities(pool, "AlertSeverity", project).await?,
        status_names: read_status_names(pool, project).await?,
        policy_names,
        policy_repeat_settings,
        project_has_on_call_policies,
        project_has_incident_on_call_rules: has_enabled(pool, "IncidentOnCallRule", project)
            .await?,
        project_has_alert_on_call_rules: has_enabled(pool, "AlertOnCallRule", project).await?
            || has_alert_episode_rules,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_policy_repeats_only_while_repeat_is_on_and_never_fewer_than_no_times() {
        assert_eq!(repeats_allowed(Some(true), Some(3)), 3);
        assert_eq!(repeats_allowed(Some(true), Some(0)), 0);
        assert_eq!(repeats_allowed(Some(true), Some(-2)), 0);
        assert_eq!(repeats_allowed(Some(true), None), 0);
        assert_eq!(repeats_allowed(Some(false), Some(3)), 0);
        assert_eq!(repeats_allowed(None, Some(3)), 0);
    }
}
