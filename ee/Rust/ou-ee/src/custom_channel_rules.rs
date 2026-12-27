//! Adding a custom channel to everybody's on-call rules: Node's
//! `ee/Server/CustomNotificationChannels/AddCustomChannelToEveryonesRules.ts`, run by the
//! `OnCallDutyPolicy:AddCustomChannelToEveryonesRules` job (#14512).
//!
//! A channel that pages everyone (`CustomNotificationChannel.pageEveryoneByDefault`) is in
//! everybody's default rules, in every project: the rules a verified method gets, for every
//! severity (delegating to the shared port of Node's
//! `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod` in
//! `ou_notifications::user_notification_rule_defaults`, which for a custom channel never reads
//! the project's default paging ladder: every rule pages at once). This adds it for everybody
//! who was a member when it started paging everyone.
//!
//! Its work is every channel that is on, pages everyone and has not been added yet
//! (`addedToEveryonesRulesAt` empty), so a run stopped part way is taken up by the next, and a
//! channel done is never swept again: somebody who removed it from their rules afterwards keeps
//! it removed, also when it is turned off and on again. Whoever joins later gets it as they join,
//! or here, once it is on again, when it was off as they joined (`ou_joined_while_channel_off`).
//! Every write is guarded by what already exists - a rule for that person, channel, type and
//! severity is never written twice.

use chrono::{DateTime, Utc};
use ou_notifications::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method_with_options, DefaultLadderSource,
    VerifiedNotificationMethod,
};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// The job's name, as Node's `ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME` has it.
pub const ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB: &str =
    "OnCallDutyPolicy:AddCustomChannelToEveryonesRules";

/// Members read at a time (Node's `PAGE_SIZE`, `LIMIT_PER_PROJECT`).
pub const MEMBERS_PER_PAGE: i64 = 10_000;

/// How a run went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomChannelRulesRun {
    /// The channels added to everybody's rules, and marked done.
    pub finished: u64,
    /// The people who joined a project while a channel was off, and have it now.
    pub joined: u64,
    /// What failed of both: logged, and left to the next run.
    pub failed: u64,
    /// The first of their errors.
    pub first_error: Option<String>,
}

impl CustomChannelRulesRun {
    fn failed_to_add(&mut self, channel: &str, whose: &str, error: &sqlx::Error) {
        let message = format!("Could not add the custom channel {channel} to {whose} on-call rules. The next run tries again: {error}");
        tracing::error!("{message}");
        self.failed += 1;
        self.first_error.get_or_insert(message);
    }
}

/// Adds every channel still to do to everybody's rules, and marks each one done (Node's
/// `AddCustomChannelToEveryonesRules.run`); then the channels that are on again to the rules of
/// those who joined while they were off. What fails is logged and left to the next run; the rest
/// carries on.
pub async fn add_custom_channels_to_everyones_rules(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<CustomChannelRulesRun, sqlx::Error> {
    add_custom_channels_to_everyones_rules_paged(pool, now, MEMBERS_PER_PAGE).await
}

/// [`add_custom_channels_to_everyones_rules`], reading `page_size` members at a time.
pub async fn add_custom_channels_to_everyones_rules_paged(
    pool: &PgPool,
    now: DateTime<Utc>,
    page_size: i64,
) -> Result<CustomChannelRulesRun, sqlx::Error> {
    let channels: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT _id, COALESCE(name, '') FROM "CustomNotificationChannel"
           WHERE "isEnabled" = true
             AND "pageEveryoneByDefault" = true
             AND "addedToEveryonesRulesAt" IS NULL
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, _id ASC"#,
    )
    .fetch_all(pool)
    .await?;

    let mut run = CustomChannelRulesRun::default();
    for (channel_id, name) in channels {
        let added = async {
            add_custom_channel_to_everyones_rules(pool, channel_id, page_size).await?;
            sqlx::query(
                r#"UPDATE "CustomNotificationChannel"
                   SET "addedToEveryonesRulesAt" = $2
                   WHERE _id = $1"#,
            )
            .bind(channel_id)
            .bind(now)
            .execute(pool)
            .await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        match added {
            Ok(()) => run.finished += 1,
            Err(error) => {
                run.failed_to_add(&format!("{channel_id} ({name})"), "everyone's", &error);
            }
        }
    }
    add_channels_to_rules_of_who_waited(pool, &mut run).await?;
    Ok(run)
}

/// Gives the channels that are on to those who joined a project while they were off, unless they
/// have left it since. They get each once, as on joining.
async fn add_channels_to_rules_of_who_waited(
    pool: &PgPool,
    run: &mut CustomChannelRulesRun,
) -> Result<(), sqlx::Error> {
    let waiting: Vec<(Uuid, Uuid, Uuid, bool)> = sqlx::query_as(
        r#"SELECT waiting."channel_id", waiting."project_id", waiting."user_id",
                  EXISTS (
                      SELECT 1 FROM "TeamMember" AS member
                      WHERE member."projectId" = waiting."project_id"
                        AND member."userId" = waiting."user_id"
                        AND member."hasAcceptedInvitation" = true
                        AND member."deletedAt" IS NULL
                  )
           FROM "ou_joined_while_channel_off" AS waiting
           JOIN "CustomNotificationChannel" AS channel ON channel._id = waiting."channel_id"
           WHERE channel."isEnabled" = true
             AND channel."pageEveryoneByDefault" = true
             AND channel."deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await?;
    for (channel_id, project_id, user_id, is_member) in waiting {
        let added = async {
            if is_member {
                add_default_custom_channel_rules(pool, project_id, user_id, channel_id).await?;
            }
            sqlx::query(
                r#"DELETE FROM "ou_joined_while_channel_off"
                   WHERE "channel_id" = $1 AND "project_id" = $2 AND "user_id" = $3"#,
            )
            .bind(channel_id)
            .bind(project_id)
            .bind(user_id)
            .execute(pool)
            .await
        }
        .await;
        match added {
            Ok(_) => run.joined += u64::from(is_member),
            Err(error) => {
                run.failed_to_add(
                    &channel_id.to_string(),
                    &format!("user {user_id}'s"),
                    &error,
                );
            }
        }
    }
    Ok(())
}

/// Adds one channel to the default rules of every accepted member of every project (Node's
/// `addToEveryonesRules`). A person on several teams of one project is one member of it, so each
/// (project, person) pair is done once. Returns how many pairs it went through.
pub async fn add_custom_channel_to_everyones_rules(
    pool: &PgPool,
    channel_id: Uuid,
    page_size: i64,
) -> Result<u64, sqlx::Error> {
    let mut done: HashSet<(Uuid, Uuid)> = HashSet::new();
    let mut after: Option<Uuid> = None;
    loop {
        let members: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT _id, "projectId", "userId" FROM "TeamMember"
               WHERE "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR _id > $1)
               ORDER BY _id ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(page_size.max(1))
        .fetch_all(pool)
        .await?;
        for (_, project_id, user_id) in &members {
            if done.insert((*project_id, *user_id)) {
                add_default_custom_channel_rules(pool, *project_id, *user_id, channel_id).await?;
            }
        }
        if i64::try_from(members.len()).unwrap_or(i64::MAX) < page_size.max(1) {
            break;
        }
        after = members.last().map(|(id, _, _)| *id);
    }
    Ok(u64::try_from(done.len()).unwrap_or(u64::MAX))
}

/// The default rules a custom channel gets for one person in one project (Node's
/// `addDefaultNotificationRulesForVerifiedMethod` for a `customNotificationChannelId`): a rule
/// that pages at once for each incident and alert severity of the project - an incident and an
/// incident episode rule per incident severity, an alert and an alert episode rule per alert
/// severity - and the two rules about the person's shift. A rule the person already has for
/// the channel, type and severity is kept as it is. Returns how many it wrote.
pub async fn add_default_custom_channel_rules(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    channel_id: Uuid,
) -> Result<u32, sqlx::Error> {
    add_default_notification_rules_for_verified_method_with_options(
        pool,
        None,
        project_id,
        user_id,
        VerifiedNotificationMethod::CustomChannel(channel_id),
        DefaultLadderSource::ReadFromProject,
    )
    .await
    .map_err(|err| sqlx::Error::Protocol(err.to_string()))
}
