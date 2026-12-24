//! How a page reaches one person, read as a real page reads it, without sending anything:
//! their on-call rules for the page's kind and severity (`OnCallTestPageService
//! .getPersonPreview`, `getPreviewMethodsOfRule`), what the fallback picks of their methods when
//! no rule covers the severity (`UserNotificationRuleService.getFallbackRules`,
//! `getFallbackRuleChannels`, `getFallbackRuleUndeliveredChannels`), and what On-Call
//! Readiness says of their methods (`WhoIsToldService.keepReadiness`).

use super::model::{Channel, RecordKind, RuleMethod};
use crate::readiness::PersonReadiness;
use crate::state::DomainError;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// How many rules of a person are read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The row the server's settings are saved in (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// The on-call rules a page of this kind runs (`getOnCallPageRuleType`): a person's rules for
/// incidents or alerts, or - for the page of an episode a grouping rule opens - for incident or
/// alert episodes.
pub fn page_rule_type(kind: RecordKind, is_episode: bool) -> &'static str {
    match (kind, is_episode) {
        (RecordKind::Incident, false) => "When incident on-call policy is executed",
        (RecordKind::Alert, false) => "When alert on-call policy is executed",
        (RecordKind::Incident, true) => "When incident episode on-call policy is executed",
        (RecordKind::Alert, true) => "When alert episode on-call policy is executed",
    }
}

/// What a page of one kind and severity reads of a person (`OnCallTestPagePreviewPerson`): their
/// name, the methods their rules page, whether they have no rule, and whether they opted out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonPreview {
    /// Their name, else their email address.
    pub user_name: String,
    /// The methods their rules page, in the order a page reaches them.
    pub methods: Vec<RuleMethod>,
    /// No rule of theirs covers the kind and severity.
    pub has_no_rule: bool,
    /// They opted out of the kind and severity.
    pub is_opted_out: bool,
}

/// What the fallback picks of a person's methods, by channel, in the order it sends them, and
/// of those the channels by which it picks only methods whose last pages were not delivered
/// (`FallbackChannels`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FallbackChannels {
    /// The channels, each once.
    pub channels: Vec<Channel>,
    /// The channels whose every pick's last pages were not delivered.
    pub undelivered: Vec<Channel>,
}

/// What a person's Readiness says of their methods (`keepReadiness`): the channels of the ones a
/// page may go to - verified, or used unverified because an admin added them - and the ids of
/// the ones whose last pages were not delivered, lower-cased.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadinessMethods {
    /// The channels a page may go to, one per method.
    pub verified_channels: Vec<Channel>,
    /// The methods whose last pages were not delivered, by lower-cased id.
    pub undelivered_method_ids: HashSet<String>,
}

/// What a person's Readiness says of their methods (`keepReadiness`, `verifiedChannelsOf`).
pub fn readiness_methods(person: &PersonReadiness) -> ReadinessMethods {
    ReadinessMethods {
        verified_channels: person
            .methods
            .iter()
            .filter(|method| method.is_verified || method.is_usable_unverified)
            .filter_map(|method| Channel::parse(&method.method_type))
            .collect(),
        undelivered_method_ids: person
            .methods
            .iter()
            .filter(|method| method.is_undelivered)
            .map(|method| method.method_id.to_lowercase())
            .collect(),
    }
}

/// Whether a page may go to a phone number (`isPhoneNotificationMethodUsableForDelivery`):
/// verified, or added by an administrator while this server pages such numbers.
fn is_phone_usable(is_verified: bool, is_added_by_admin: bool, allow_unverified: bool) -> bool {
    is_verified || (is_added_by_admin && allow_unverified)
}

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Who is told could not read {what}: {error}"))
}

/// Whether this server pages numbers administrators added before they are verified
/// (`GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications`): never on OneUptime Cloud,
/// and a read that fails is a no.
pub async fn allows_unverified_admin_phones(pool: &PgPool, is_billing_enabled: bool) -> bool {
    if is_billing_enabled {
        return false;
    }
    match sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "allowUnverifiedAdminPhoneNotifications" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await
    {
        Ok(value) => value.flatten().unwrap_or(false),
        Err(error) => {
            tracing::error!(
                "Who is told could not read whether unverified admin phones are paged: {error}"
            );
            false
        }
    }
}

/// Whether the server has push notifications turned off (`getPushNotificationsTurnedOff`): a
/// read that fails leaves the fallback as it was.
pub(super) async fn is_push_turned_off(pool: &PgPool) -> bool {
    match sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "disablePushNotifications" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await
    {
        Ok(value) => value.flatten().unwrap_or(false),
        Err(error) => {
            tracing::error!("Who is told could not read whether push is turned off: {error}");
            false
        }
    }
}

/// The methods one rule of a person pages, as a page reaches them (`getPreviewMethodsOfRule`),
/// in the order a preview lists them.
#[derive(Debug, Clone, Default)]
struct RuleRow {
    notify_after_minutes: i64,
    email: Option<(String, bool)>,
    sms: Option<(String, bool, bool)>,
    whatsapp: Option<(String, bool)>,
    telegram: Option<bool>,
    slack: Option<bool>,
    microsoft_teams: Option<bool>,
    mattermost: Option<bool>,
    webhook: bool,
    call: Option<(bool, bool)>,
    custom_channel: Option<bool>,
    push: Option<bool>,
}

impl RuleRow {
    fn methods(&self, allow_unverified: bool, undelivered: &HashSet<String>) -> Vec<RuleMethod> {
        let is_undelivered = |id: &str| undelivered.contains(&id.to_lowercase());
        let waits = self.notify_after_minutes > 0;
        let mut methods = Vec::new();
        let mut add = |channel: Channel, is_verified: bool, is_undelivered: bool| {
            methods.push(RuleMethod {
                channel,
                is_verified,
                is_undelivered,
                waits,
            });
        };
        if let Some((id, verified)) = &self.email {
            add(Channel::Email, *verified, is_undelivered(id));
        }
        if let Some((id, verified, by_admin)) = &self.sms {
            add(
                Channel::Sms,
                is_phone_usable(*verified, *by_admin, allow_unverified),
                is_undelivered(id),
            );
        }
        if let Some((id, verified)) = &self.whatsapp {
            add(Channel::WhatsApp, *verified, is_undelivered(id));
        }
        if let Some(verified) = self.telegram {
            add(Channel::Telegram, verified, false);
        }
        if let Some(verified) = self.slack {
            add(Channel::Slack, verified, false);
        }
        if let Some(verified) = self.microsoft_teams {
            add(Channel::MicrosoftTeams, verified, false);
        }
        if let Some(verified) = self.mattermost {
            add(Channel::Mattermost, verified, false);
        }
        // A webhook needs no verification.
        if self.webhook {
            add(Channel::Webhook, true, false);
        }
        if let Some((verified, by_admin)) = self.call {
            add(
                Channel::Call,
                is_phone_usable(verified, by_admin, allow_unverified),
                false,
            );
        }
        if let Some(is_enabled) = self.custom_channel {
            add(Channel::CustomChannel, is_enabled, false);
        }
        if let Some(verified) = self.push {
            add(Channel::Push, verified, false);
        }
        methods
    }
}

/// Whose page a preview is of: a person of a project, by a page of which kind - an episode's
/// or not - and severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageOf {
    /// The project.
    pub project: Uuid,
    /// The person.
    pub user: Uuid,
    /// What opens: an incident or an alert.
    pub kind: RecordKind,
    /// Whether the page is of the episode a grouping rule opens for it.
    pub is_episode: bool,
    /// The severity it opens at.
    pub severity: Uuid,
}

/// What a page reads of a person (`getPersonPreview` as the view of who would be told asks it:
/// no addresses, and the fallback read on its own): their rules for the page's kind and
/// severity while they are a member of the project - opt-outs left out
/// (`UserOnCallLogService.getPagingRulesQuery`) - in the order a page reaches them
/// (`sortRulesAsAPageReachesThem`), each method marked whether its last pages were not
/// delivered (`undelivered`, Readiness's own ids); with none, whether they opted out.
pub async fn read_person_preview(
    pool: &PgPool,
    page: PageOf,
    allow_unverified: bool,
    custom_channels_are_active: bool,
    undelivered: &HashSet<String>,
) -> Result<PersonPreview, DomainError> {
    let PageOf {
        project,
        user,
        kind,
        is_episode,
        severity,
    } = page;
    let rule_type = page_rule_type(kind, is_episode);
    let severity_column = match kind {
        RecordKind::Incident => "incidentSeverityId",
        RecordKind::Alert => "alertSeverityId",
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."notifyAfterMinutes",
                  e."_id"::text AS "emailId", e."isVerified" AS "emailVerified",
                  s."_id"::text AS "smsId", s."isVerified" AS "smsVerified",
                      s."isAddedByAdmin" AS "smsByAdmin",
                  w."_id"::text AS "whatsAppId", w."isVerified" AS "whatsAppVerified",
                  t."_id" IS NOT NULL AS "hasTelegram", t."isVerified" AS "telegramVerified",
                  sl."_id" IS NOT NULL AS "hasSlack", sl."isVerified" AS "slackVerified",
                  mt."_id" IS NOT NULL AS "hasTeams", mt."isVerified" AS "teamsVerified",
                  mm."_id" IS NOT NULL AS "hasMattermost", mm."isVerified" AS "mattermostVerified",
                  wh."_id" IS NOT NULL AS "hasWebhook",
                  c."_id" IS NOT NULL AS "hasCall", c."isVerified" AS "callVerified",
                      c."isAddedByAdmin" AS "callByAdmin",
                  cc."_id" IS NOT NULL AS "hasCustomChannel", cc."isEnabled" AS "customChannelEnabled",
                  p."_id" IS NOT NULL AS "hasPush", p."isVerified" AS "pushVerified"
           FROM "UserNotificationRule" r
           LEFT JOIN "UserEmail" e ON e."_id" = r."userEmailId" AND e."deletedAt" IS NULL
           LEFT JOIN "UserSMS" s ON s."_id" = r."userSmsId" AND s."deletedAt" IS NULL
           LEFT JOIN "UserWhatsApp" w ON w."_id" = r."userWhatsAppId" AND w."deletedAt" IS NULL
           LEFT JOIN "UserTelegram" t ON t."_id" = r."userTelegramId" AND t."deletedAt" IS NULL
           LEFT JOIN "UserSlack" sl ON sl."_id" = r."userSlackId" AND sl."deletedAt" IS NULL
           LEFT JOIN "UserMicrosoftTeams" mt ON mt."_id" = r."userMicrosoftTeamsId" AND mt."deletedAt" IS NULL
           LEFT JOIN "UserMattermost" mm ON mm."_id" = r."userMattermostId" AND mm."deletedAt" IS NULL
           LEFT JOIN "UserWebhook" wh ON wh."_id" = r."userWebhookId" AND wh."deletedAt" IS NULL
           LEFT JOIN "UserCall" c ON c."_id" = r."userCallId" AND c."deletedAt" IS NULL
           LEFT JOIN "CustomNotificationChannel" cc
             ON cc."_id" = r."customNotificationChannelId" AND cc."deletedAt" IS NULL
           LEFT JOIN "UserPush" p ON p."_id" = r."userPushId" AND p."deletedAt" IS NULL
           WHERE r."userId" = $1 AND r."projectId" = $2 AND r."ruleType" = $3
             AND r."{severity_column}" = $4
             AND (r."isOptOut" IS NULL OR r."isOptOut" NOT IN (true))
             AND r."deletedAt" IS NULL
             AND EXISTS (SELECT 1 FROM "TeamMember" m
                         WHERE m."projectId" = $2 AND m."userId" = r."userId"
                           AND m."hasAcceptedInvitation" = true AND m."deletedAt" IS NULL)
           ORDER BY r."notifyAfterMinutes" ASC, r."createdAt" ASC, r."_id" ASC
           LIMIT $5"#
    )))
    .bind(user)
    .bind(project)
    .bind(rule_type)
    .bind(severity)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("a person's on-call rules"))?;
    let flag = |row: &sqlx::postgres::PgRow, column: &str| {
        row.try_get::<Option<bool>, _>(column)
            .ok()
            .flatten()
            .unwrap_or(false)
    };
    let text = |row: &sqlx::postgres::PgRow, column: &str| {
        row.try_get::<Option<String>, _>(column).ok().flatten()
    };
    let mut rules: Vec<RuleRow> = rows
        .iter()
        .map(|row| RuleRow {
            notify_after_minutes: row
                .try_get::<Option<i32>, _>("notifyAfterMinutes")
                .ok()
                .flatten()
                .map(i64::from)
                .unwrap_or(0),
            email: text(row, "emailId").map(|id| (id, flag(row, "emailVerified"))),
            sms: text(row, "smsId")
                .map(|id| (id, flag(row, "smsVerified"), flag(row, "smsByAdmin"))),
            whatsapp: text(row, "whatsAppId").map(|id| (id, flag(row, "whatsAppVerified"))),
            telegram: flag(row, "hasTelegram").then(|| flag(row, "telegramVerified")),
            slack: flag(row, "hasSlack").then(|| flag(row, "slackVerified")),
            microsoft_teams: flag(row, "hasTeams").then(|| flag(row, "teamsVerified")),
            mattermost: flag(row, "hasMattermost").then(|| flag(row, "mattermostVerified")),
            webhook: flag(row, "hasWebhook"),
            call: flag(row, "hasCall")
                .then(|| (flag(row, "callVerified"), flag(row, "callByAdmin"))),
            // A rule's custom channel reaches nobody while custom channels are not active.
            custom_channel: (flag(row, "hasCustomChannel") && custom_channels_are_active)
                .then(|| flag(row, "customChannelEnabled")),
            push: flag(row, "hasPush").then(|| flag(row, "pushVerified")),
        })
        .collect();
    // In the order a page reaches them: no wait first (a rule with none set waits no
    // minutes), the same wait as read. A stable sort, as JavaScript's.
    rules.sort_by_key(|rule| rule.notify_after_minutes);

    let user_name: String = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(failed("a person's name"))?
    .and_then(|(name, email)| {
        name.filter(|name| !name.is_empty())
            .or(email.filter(|email| !email.is_empty()))
    })
    .unwrap_or_default();

    let is_opted_out = if rules.is_empty() {
        sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "UserNotificationRule"
               WHERE "userId" = $1 AND "projectId" = $2 AND "ruleType" = $3
                 AND "{severity_column}" = $4 AND "isOptOut" = true AND "deletedAt" IS NULL
               LIMIT 1"#
        )))
        .bind(user)
        .bind(project)
        .bind(rule_type)
        .bind(severity)
        .fetch_optional(pool)
        .await
        .map_err(failed("a person's opt-outs"))?
        .is_some()
    } else {
        false
    };

    Ok(PersonPreview {
        user_name,
        methods: rules
            .iter()
            .flat_map(|rule| rule.methods(allow_unverified, undelivered))
            .collect(),
        has_no_rule: rules.is_empty(),
        is_opted_out,
    })
}

/// The project's SMS, call, WhatsApp and Telegram switches, as its row holds them.
type ProjectSwitches = (Option<bool>, Option<bool>, Option<bool>, Option<bool>);

/// One method the fallback picked (`FallbackRule`): its channel, and the id of its row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FallbackPick {
    pub(crate) channel: Channel,
    pub(crate) method_id: String,
}

/// A person's methods of one kind in the project, in the order they were added.
async fn methods_of(
    pool: &PgPool,
    table: &str,
    project: Uuid,
    user: Uuid,
    condition: &str,
) -> Result<Vec<String>, DomainError> {
    sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"::text FROM "{table}"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL {condition}
           ORDER BY "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project)
    .bind(user)
    .fetch_all(pool)
    .await
    .map_err(failed("a person's notification methods"))
}

/// What the fallback picks of a person's methods for a kind of page, read and not sent
/// (`getFallbackRules`), as `choose_fallback_methods` picks them for a page: every free verified
/// method - each push device while the server has push on, each email address, each Slack,
/// Microsoft Teams and Mattermost account while the project's connection to it works, and each
/// custom channel that pages everyone - or else one paid one on a channel the project has on, a
/// verified number first, an administrator's number while this server pages those, or else a
/// webhook; of several numbers or webhooks the one added last. It asks nothing of the person's
/// membership or of the project's fallback switch: its caller does.
///
/// A custom channel is read as this server's pages read it (`LiveNotificationDispatcher`): the
/// ones paging everyone, only while custom channels are active (Node's
/// `CustomNotificationChannelService.getChannelsPagingEveryone`, #15174).
pub(crate) async fn read_fallback_picks(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    allow_unverified: bool,
    custom_channels_are_active: bool,
) -> Result<Vec<FallbackPick>, DomainError> {
    let verified = r#"AND "isVerified" = true"#;
    let mut chosen: Vec<FallbackPick> = Vec::new();
    let mut pick = |channel: Channel, method_ids: Vec<String>| {
        chosen.extend(
            method_ids
                .into_iter()
                .map(|method_id| FallbackPick { channel, method_id }),
        );
    };
    if !is_push_turned_off(pool).await {
        pick(
            Channel::Push,
            methods_of(pool, "UserPush", project, user, verified).await?,
        );
    }
    pick(
        Channel::Email,
        methods_of(pool, "UserEmail", project, user, verified).await?,
    );
    let slack = methods_of(pool, "UserSlack", project, user, verified).await?;
    let teams = methods_of(pool, "UserMicrosoftTeams", project, user, verified).await?;
    let mattermost = methods_of(pool, "UserMattermost", project, user, verified).await?;
    // A workspace whose connection is not working reaches nobody (#12939, #13055); one that
    // cannot be read leaves the methods as they are.
    let has_account = !(slack.is_empty() && teams.is_empty() && mattermost.is_empty());
    let not_working: HashSet<String> = if has_account {
        sqlx::query_scalar::<_, String>(
            r#"SELECT "workspaceType" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "brokenSince" IS NOT NULL
                 AND "workspaceType" IS NOT NULL
               LIMIT $2"#,
        )
        .bind(project)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("Who is told could not read the project's workspaces: {error}");
            Vec::new()
        })
        .into_iter()
        .collect()
    } else {
        HashSet::new()
    };
    if !not_working.contains("Slack") {
        pick(Channel::Slack, slack);
    }
    if !not_working.contains("MicrosoftTeams") {
        pick(Channel::MicrosoftTeams, teams);
    }
    if !not_working.contains("Mattermost") {
        pick(Channel::Mattermost, mattermost);
    }
    let paging_everyone: Vec<String> = sqlx::query_scalar::<_, String>(
        r#"SELECT "_id"::text FROM "CustomNotificationChannel"
           WHERE "isEnabled" = true AND "pageEveryoneByDefault" = true AND "deletedAt" IS NULL
             AND $1
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(custom_channels_are_active)
    .fetch_all(pool)
    .await
    .unwrap_or_else(|error| {
        tracing::error!("Who is told could not read the custom channels: {error}");
        Vec::new()
    });
    pick(Channel::CustomChannel, paging_everyone);
    if !chosen.is_empty() {
        return Ok(chosen);
    }

    let switches: Option<ProjectSwitches> = sqlx::query_as(
        r#"SELECT "enableSmsNotifications", "enableCallNotifications",
                      "enableWhatsAppNotifications", "enableTelegramNotifications"
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(failed("the project's notification channels"))?;
    let (sms_on, call_on, whatsapp_on, telegram_on) = switches
        .map(|(sms, call, whatsapp, telegram)| {
            (
                sms.unwrap_or(false),
                call.unwrap_or(false),
                whatsapp.unwrap_or(false),
                telegram.unwrap_or(false),
            )
        })
        .unwrap_or_default();
    for (channel, table, is_on) in [
        (Channel::Sms, "UserSMS", sms_on),
        (Channel::Call, "UserCall", call_on),
    ] {
        if !is_on {
            continue;
        }
        let mut found = methods_of(pool, table, project, user, verified).await?;
        if found.is_empty() && allow_unverified {
            let by_admin = r#"AND "isAddedByAdmin" = true"#;
            found = methods_of(pool, table, project, user, by_admin).await?;
        }
        if let Some(method_id) = found.pop() {
            return Ok(vec![FallbackPick { channel, method_id }]);
        }
    }
    for (channel, table, is_on) in [
        (Channel::WhatsApp, "UserWhatsApp", whatsapp_on),
        (Channel::Telegram, "UserTelegram", telegram_on),
    ] {
        if !is_on {
            continue;
        }
        let mut found = methods_of(pool, table, project, user, verified).await?;
        if let Some(method_id) = found.pop() {
            return Ok(vec![FallbackPick { channel, method_id }]);
        }
    }
    // A webhook has no verification at all.
    let mut webhooks = methods_of(pool, "UserWebhook", project, user, "").await?;
    if let Some(method_id) = webhooks.pop() {
        return Ok(vec![FallbackPick {
            channel: Channel::Webhook,
            method_id,
        }]);
    }
    Ok(Vec::new())
}

/// The channels of what the fallback picked, in the order it sends them, each once
/// (`getFallbackRuleChannels`), and of those the ones by which it picked only methods whose last
/// pages were not delivered (`getFallbackRuleUndeliveredChannels`): an email address, a text
/// number or a WhatsApp number among `undelivered`, as Readiness tells them by the id of their
/// row.
fn fallback_channels_of(picks: &[FallbackPick], undelivered: &HashSet<String>) -> FallbackChannels {
    let mut channels: Vec<Channel> = Vec::new();
    let mut undelivered_channels: Vec<Channel> = Vec::new();
    let mut delivered_channels: Vec<Channel> = Vec::new();
    for pick in picks {
        if !channels.contains(&pick.channel) {
            channels.push(pick.channel);
        }
        let is_undelivered = matches!(
            pick.channel,
            Channel::Email | Channel::Sms | Channel::WhatsApp
        ) && undelivered.contains(&pick.method_id.to_lowercase());
        let list = if is_undelivered {
            &mut undelivered_channels
        } else {
            &mut delivered_channels
        };
        if !list.contains(&pick.channel) {
            list.push(pick.channel);
        }
    }
    FallbackChannels {
        channels,
        undelivered: undelivered_channels
            .into_iter()
            .filter(|channel| !delivered_channels.contains(channel))
            .collect(),
    }
}

/// What the fallback picks of a person's methods for a kind of page (`readFallbackChannels`),
/// with the channels whose every pick's last pages were not delivered.
pub async fn read_fallback_channels(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    allow_unverified: bool,
    custom_channels_are_active: bool,
    undelivered: &HashSet<String>,
) -> Result<FallbackChannels, DomainError> {
    let picks = read_fallback_picks(
        pool,
        project,
        user,
        allow_unverified,
        custom_channels_are_active,
    )
    .await?;
    Ok(fallback_channels_of(&picks, undelivered))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::readiness::Status;
    use crate::state::ReadinessMethodRecord;

    fn method(channel: Channel, is_verified: bool, is_undelivered: bool) -> RuleMethod {
        RuleMethod {
            channel,
            is_verified,
            is_undelivered,
            waits: false,
        }
    }

    #[test]
    fn a_rule_pages_its_methods_in_the_order_a_preview_lists_them() {
        let rule = RuleRow {
            notify_after_minutes: 0,
            email: Some(("E1".to_string(), true)),
            sms: Some(("s1".to_string(), false, true)),
            whatsapp: Some(("w1".to_string(), true)),
            telegram: Some(false),
            slack: Some(true),
            microsoft_teams: Some(true),
            mattermost: Some(false),
            webhook: true,
            call: Some((false, false)),
            custom_channel: Some(false),
            push: Some(true),
        };
        let undelivered: HashSet<String> = ["e1".to_string(), "w1".to_string()].into();
        assert_eq!(
            rule.methods(false, &undelivered),
            vec![
                method(Channel::Email, true, true),
                method(Channel::Sms, false, false),
                method(Channel::WhatsApp, true, true),
                method(Channel::Telegram, false, false),
                method(Channel::Slack, true, false),
                method(Channel::MicrosoftTeams, true, false),
                method(Channel::Mattermost, false, false),
                method(Channel::Webhook, true, false),
                method(Channel::Call, false, false),
                method(Channel::CustomChannel, false, false),
                method(Channel::Push, true, false),
            ]
        );
        // A number an administrator added is paged once this server pages such numbers.
        assert_eq!(
            rule.methods(true, &HashSet::new())[1],
            method(Channel::Sms, true, false)
        );
    }

    fn pick(channel: Channel, id: &str) -> FallbackPick {
        FallbackPick {
            channel,
            method_id: id.to_string(),
        }
    }

    #[test]
    fn the_fallback_says_each_channel_once_and_one_still_delivered_is_enough() {
        let undelivered: HashSet<String> = ["a".to_string(), "b".to_string()].into();
        assert_eq!(
            fallback_channels_of(
                &[
                    pick(Channel::Email, "A"),
                    pick(Channel::CustomChannel, "x"),
                    pick(Channel::CustomChannel, "y"),
                ],
                &undelivered
            ),
            FallbackChannels {
                channels: vec![Channel::Email, Channel::CustomChannel],
                undelivered: vec![Channel::Email],
            }
        );
        assert_eq!(
            fallback_channels_of(&[pick(Channel::Sms, "c")], &undelivered),
            FallbackChannels {
                channels: vec![Channel::Sms],
                undelivered: Vec::new(),
            }
        );
    }

    #[test]
    fn readiness_says_which_methods_a_page_may_go_to_and_which_stopped_getting_them() {
        let record = |id: &str, kind: &str, verified: bool, usable: bool, undelivered: bool| {
            ReadinessMethodRecord {
                method_id: id.to_string(),
                method_type: kind.to_string(),
                masked_identifier: String::new(),
                is_verified: verified,
                is_added_by_admin: usable,
                is_usable_unverified: usable,
                is_undelivered: undelivered,
            }
        };
        let person = PersonReadiness {
            user_id: "u".to_string(),
            user_name: "Ana".to_string(),
            user_email: String::new(),
            user_profile_picture_id: None,
            status: Status::Ready,
            methods: vec![
                record("M1", "SMS", false, true, true),
                record("m2", "Email", true, false, false),
                record("m3", "Call", false, false, false),
            ],
            coverage: Vec::new(),
            reasons: Vec::new(),
            is_missing_phone_method: false,
            reached_via: Vec::new(),
            teams: Vec::new(),
        };
        assert_eq!(
            readiness_methods(&person),
            ReadinessMethods {
                verified_channels: vec![Channel::Sms, Channel::Email],
                undelivered_method_ids: ["m1".to_string()].into(),
            }
        );
    }

    #[test]
    fn a_page_runs_the_rules_of_its_kind() {
        assert_eq!(
            page_rule_type(RecordKind::Alert, true),
            "When alert episode on-call policy is executed"
        );
        assert_eq!(
            page_rule_type(RecordKind::Incident, false),
            "When incident on-call policy is executed"
        );
    }
}
