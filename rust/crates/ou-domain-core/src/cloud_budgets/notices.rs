//! A threshold below 100% tells the budget's people rather than raising an alert, as Node's
//! `CloudBudgetNotices` does: each person the budget names, and each accepted member of a team
//! it names, who may read cloud budgets, is told once a window and threshold - by email and
//! the other channels of their own notification settings.
//!
//! Whom to tell is written first (`OwnerNotificationDelivery`, kind
//! `CloudBudgetThresholdPassed`), before the budget's state says the threshold was passed; a
//! run that stops part way leaves the rest `Pending`, and the next run tells them
//! (`OwnerNotificationDeliveries.resume`), giving up on one a third run could not tell.

use super::budget::ALERT_FROM_PERCENT;
use super::decide::AlertState;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::find_table;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_runtime::job_failures::one_failed;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_ALERT_CREATED_OWNER,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The kind of the deliveries.
pub const NOTICE_KIND: &str = "CloudBudgetThresholdPassed";

/// The notification setting a notice is sent by
/// (`SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION`).
pub const NOTICE_EVENT_TYPE: &str =
    "Send notification when a cloud budget that names me or my team passes a threshold";

/// The email template a notice is written with.
pub const NOTICE_EMAIL_TEMPLATE: &str = "CloudBudgetThresholdPassed.hbs";

/// A run that stopped part way is taken up after this long.
pub const RESUME_AFTER_MINUTES: i64 = 2;

/// A person three runs set out to tell and did not is not told.
pub const ATTEMPTS_AT_MOST: i32 = 3;

/// At most this many notices are taken up a run.
pub const TAKEN_UP_PER_RUN_AT_MOST: i64 = 100;

/// What every member of a project holds there besides their teams' permissions.
const MEMBER_PERMISSIONS: [&str; 3] = ["CurrentUser", "UnAuthorizedSsoUser", "ProjectUser"];

/// `getOccurrence`: a window and threshold as one number - "2026-11" and 80 are 2026110080.
pub fn occurrence(window_key: &str, threshold: f64) -> i32 {
    let month: i64 = window_key
        .get(..7)
        .unwrap_or(window_key)
        .replacen('-', "", 1)
        .parse()
        .unwrap_or(0);
    let threshold = ou_model_hooks::js::round(threshold).clamp(0.0, 9999.0) as i64;
    i32::try_from(month * 10_000 + threshold).unwrap_or(0)
}

/// `getThresholdOfOccurrence`.
pub fn threshold_of_occurrence(occurrence: i32) -> f64 {
    f64::from(occurrence % 10_000)
}

/// The alert of a budget that a notice tells of.
#[derive(Debug, Clone, Copy, PartialEq)]
enum RaisedAlert {
    /// Its window is on course to be passed.
    OnCourse,
    /// Its spend passed this share, in percent.
    Share(f64),
}

/// The alerts of a budget, as its notices tell of them: the one it raised in its window, and those
/// that its people can count on.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetAlerts {
    raised: Option<RaisedAlert>,
    /// The next share that raises one as it is passed.
    next_share: Option<f64>,
    /// Whether it raises one when it is on course to be passed.
    on_projection: bool,
}

impl BudgetAlerts {
    /// Those of a budget that alerts at `thresholds`, lowest first, and told `told` in its window.
    pub(super) fn of(thresholds: &[f64], on_projection: bool, told: &AlertState) -> Self {
        let told_up_to = told.thresholds.iter().copied().fold(0.0, f64::max);
        let raised = if told_up_to >= ALERT_FROM_PERCENT {
            Some(RaisedAlert::Share(told_up_to))
        } else {
            told.projection.then_some(RaisedAlert::OnCourse)
        };
        let mut shares = thresholds.iter().copied();
        Self {
            raised,
            next_share: shares.find(|share| *share >= ALERT_FROM_PERCENT && *share > told_up_to),
            on_projection,
        }
    }

    /// What a notice says of them.
    fn sentence(&self) -> String {
        match (self.raised, self.next_share) {
            (Some(RaisedAlert::OnCourse), Some(next)) => format!(
                "An alert was raised that the budget is on course to be passed. It raises another at {next}%."
            ),
            (Some(RaisedAlert::OnCourse), None) => format!(
                "An alert was raised that the budget is on course to be passed. None follows at {ALERT_FROM_PERCENT}%."
            ),
            (Some(RaisedAlert::Share(share)), Some(next)) => {
                format!("An alert was raised at {share}%. The budget raises another at {next}%.")
            }
            (Some(RaisedAlert::Share(share)), None) => format!("An alert was raised at {share}%."),
            (None, Some(next)) if self.on_projection => format!(
                "No alert was raised: the budget raises one at {next}%, and when it is on course to be passed."
            ),
            (None, Some(next)) => {
                format!("No alert was raised: the budget raises one at {next}%.")
            }
            (None, None) if self.on_projection => format!(
                "No alert was raised: the budget raises one when it is on course to be passed, but none at {ALERT_FROM_PERCENT}%."
            ),
            (None, None) => {
                format!("No alert was raised, and none follows at {ALERT_FROM_PERCENT}%.")
            }
        }
    }
}

/// What a notice says (`CloudBudgetNoticeFacts`).
#[derive(Debug, Clone, PartialEq)]
pub struct NoticeFacts {
    /// The budget.
    pub budget_id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub budget_name: String,
    /// The project's name.
    pub project_name: String,
    /// The threshold passed, "80".
    pub threshold: String,
    /// What the alert would be called.
    pub title: String,
    /// What it would say.
    pub description: String,
    /// What cost the most.
    pub root_cause: Option<String>,
    /// The budget's alerts.
    pub alerts: BudgetAlerts,
    /// The budget's page.
    pub budget_link: String,
}

/// `getBudgetLink`: the budget's page on the dashboard.
pub fn budget_link(base_url: &str, project_id: Uuid, budget_id: Uuid) -> String {
    format!("{base_url}/dashboard/{project_id}/cloud/budgets/{budget_id}")
}

/// `buildContent`: the notice, for each channel.
pub fn notice_request(facts: &NoticeFacts, user_id: Uuid) -> SendUserNotificationRequest {
    let alerts = facts.alerts.sentence();
    let mut vars = Map::new();
    vars.insert("budgetName".to_string(), json!(facts.budget_name));
    vars.insert("projectName".to_string(), json!(facts.project_name));
    vars.insert("title".to_string(), json!(facts.title));
    vars.insert(
        "threshold".to_string(),
        json!(format!("{}%", facts.threshold)),
    );
    vars.insert("description".to_string(), json!(facts.description));
    vars.insert(
        "rootCause".to_string(),
        json!(facts.root_cause.clone().unwrap_or_default()),
    );
    vars.insert("alerts".to_string(), json!(alerts));
    vars.insert("budgetLink".to_string(), json!(facts.budget_link));
    let subject = format!("[Cloud Budget] {}", facts.title.replace(['{', '}'], ""));
    let sentence = format!("{}. {} {alerts}", facts.title, facts.description);
    // A phone shows little of a long text: that no alert was raised is left to the other channels.
    let push_body = match facts.alerts.raised {
        Some(_) => format!("{} {alerts} Tap to see the budget.", facts.description),
        None => format!("{} Tap to see the budget.", facts.description),
    };
    SendUserNotificationRequest {
        project_id: facts.project_id,
        user_id,
        event_type: NOTICE_EVENT_TYPE.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some(NOTICE_EMAIL_TEMPLATE.to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: build_notification_sms(&sentence),
        call_message: format!(
            "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        ),
        push_title: facts.title.clone(),
        push_body,
        push_url: Some(facts.budget_link.clone()),
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(facts.project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        },
    }
}

/// `getPeople`: the people a budget names, and the accepted members of the teams it names,
/// each once.
pub async fn people(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
    team_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut people: Vec<Uuid> = Vec::new();
    for id in user_ids {
        if !people.contains(id) {
            people.push(*id);
        }
    }
    if !team_ids.is_empty() {
        let members: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = ANY($2) AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL AND "userId" IS NOT NULL
               ORDER BY "createdAt" DESC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(team_ids)
        .fetch_all(pool)
        .await?;
        for member in members {
            if !people.contains(&member) {
                people.push(member);
            }
        }
    }
    Ok(people)
}

/// `canReadBudgets`: whether a person is a member of the project who may read its cloud
/// budgets - by the permissions of their teams there, as their sign-in would hold them.
pub async fn can_read_budgets(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT m."teamId" FROM "TeamMember" m
           JOIN "Team" t ON t."_id" = m."teamId" AND t."deletedAt" IS NULL
           WHERE m."userId" = $1 AND m."projectId" = $2 AND m."hasAcceptedInvitation" = TRUE
             AND m."deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    if teams.is_empty() {
        return Ok(false);
    }
    let allowed: Vec<String> = find_table("CloudBudget")
        .map(|table| {
            table
                .read_permissions()
                .iter()
                .map(|p| (*p).to_string())
                .collect()
        })
        .unwrap_or_default();
    let rows = sqlx::query(
        r#"SELECT tp."permission", tp."isBlockPermission",
                  EXISTS (
                      SELECT 1 FROM "TeamPermissionLabel" tpl
                      JOIN "Label" l ON l."_id" = tpl."labelId" AND l."deletedAt" IS NULL
                      WHERE tpl."teamPermissionId" = tp."_id"
                  ) AS "hasLabels"
           FROM "TeamPermission" tp
           WHERE tp."teamId" = ANY($1) AND tp."projectId" = $2 AND tp."deletedAt" IS NULL"#,
    )
    .bind(&teams)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    // Every member holds these besides their teams' (`buildUserTenantAccessPermission`).
    let mut is_allowed = MEMBER_PERMISSIONS
        .iter()
        .any(|p| allowed.iter().any(|a| a == p));
    let mut is_blocked = false;
    for row in rows {
        let permission: String = row.try_get("permission")?;
        if !allowed.contains(&permission) {
            continue;
        }
        let is_block: bool = row
            .try_get::<Option<bool>, _>("isBlockPermission")?
            .unwrap_or(false);
        let has_labels: bool = row.try_get("hasLabels")?;
        if is_block && !has_labels {
            is_blocked = true;
        }
        if !is_block {
            is_allowed = true;
        }
    }
    Ok(is_allowed && !is_blocked)
}

/// `whoCanRead`: of the people, those who may read the budget. Nobody is left out because that
/// could not be read: the budget is then checked again, and tells them all.
pub async fn who_can_read(
    pool: &PgPool,
    project_id: Uuid,
    people: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut readers = Vec::new();
    for person in people {
        if can_read_budgets(pool, project_id, *person).await? {
            readers.push(*person);
        }
    }
    Ok(readers)
}

/// A planned notice: the rows of the people still to be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// The budget's project.
    pub project_id: Uuid,
    /// The budget.
    pub budget_id: Uuid,
    /// The window and threshold.
    pub occurrence: i32,
    /// Each person to tell, with their row - none where whom to tell could not be written.
    pub to_tell: Vec<(Option<Uuid>, Uuid)>,
}

/// `CloudBudgetNotices.plan`: whom to tell, written down before anyone is; a person told of
/// this window and threshold already is not told again. Never fails: should whom to tell not
/// be written, they are told without it, and a stop part way loses the rest.
pub async fn plan(
    pool: &PgPool,
    project_id: Uuid,
    budget_id: Uuid,
    window_key: &str,
    threshold: f64,
    people: &[Uuid],
    now: DateTime<Utc>,
) -> Delivery {
    let occurrence = occurrence(window_key, threshold);
    let mut owners: Vec<Uuid> = Vec::new();
    for person in people {
        if !owners.contains(person) {
            owners.push(*person);
        }
    }
    let mut delivery = Delivery {
        project_id,
        budget_id,
        occurrence,
        to_tell: Vec::new(),
    };
    if owners.is_empty() {
        return delivery;
    }
    match write_owners_to_tell(pool, &delivery, &owners, now).await {
        Ok(pending) => {
            delivery.to_tell = pending;
        }
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                budget_id = %budget_id,
                error = %err,
                "Could not write whom {NOTICE_KIND} {budget_id} is to tell. Telling them without: a stop part way loses the rest."
            );
            delivery.to_tell = owners.iter().map(|owner| (None, *owner)).collect();
        }
    }
    delivery
}

/// `writeOwnersToTell`: a row for each person not told yet, and the rows of those still to be
/// told, in the order the people were given.
async fn write_owners_to_tell(
    pool: &PgPool,
    delivery: &Delivery,
    owners: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Vec<(Option<Uuid>, Uuid)>, sqlx::Error> {
    let mut sorted = owners.to_vec();
    sorted.sort();
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
               ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
                "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "version",
                "createdByActorType")
           SELECT $1, $2, $3, $3, $4, owner, FALSE, 'Pending', 1, $5, NULL, 1, 'System'
           FROM UNNEST($6::uuid[]) AS owner
           ORDER BY owner
           ON CONFLICT ("kind", "eventId", "occurrence", "userId") DO NOTHING"#,
    )
    .bind(delivery.project_id)
    .bind(NOTICE_KIND)
    .bind(delivery.budget_id)
    .bind(delivery.occurrence)
    .bind(now)
    .bind(&sorted)
    .execute(pool)
    .await?;
    let rows = sqlx::query(
        r#"SELECT "_id", "userId" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "status" = 'Pending'
             AND "userId" = ANY($4)
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(NOTICE_KIND)
    .bind(delivery.budget_id)
    .bind(delivery.occurrence)
    .bind(&sorted)
    .fetch_all(pool)
    .await?;
    let mut pending = Vec::with_capacity(rows.len());
    for row in rows {
        pending.push((
            Some(row.try_get::<Uuid, _>("_id")?),
            row.try_get::<Uuid, _>("userId")?,
        ));
    }
    let rank = |user: &Uuid| owners.iter().position(|p| p == user).unwrap_or(usize::MAX);
    pending.sort_by_key(|(_, user)| rank(user));
    Ok(pending)
}

/// `addCloudBudgetNotificationSettings`: a person with no setting for the notices gets one,
/// by email and the chat channels they get alerts they own in.
pub async fn ensure_notice_setting(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(NOTICE_EVENT_TYPE)
    .fetch_one(pool)
    .await?;
    if exists {
        return Ok(());
    }
    let chat: Option<(bool, bool, bool)> = sqlx::query_as(
        r#"SELECT COALESCE("alertBySlack", FALSE), COALESCE("alertByMicrosoftTeams", FALSE),
                  COALESCE("alertByMattermost", FALSE)
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(EVENT_ALERT_CREATED_OWNER)
    .fetch_optional(pool)
    .await?;
    let (slack, teams, mattermost) = chat.unwrap_or((false, false, false));
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
               "alertByTelegram", "alertByWebhook", "alertBySlack", "alertByMicrosoftTeams",
               "alertByMattermost", "alertByCustomChannel", "createdByActorType"
           )
           SELECT $1, NOW(), NOW(), 1, $2, $3, $4::text,
                  TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, $5, $6, $7, FALSE, 'System'
           WHERE NOT EXISTS (
               SELECT 1 FROM "UserNotificationSetting"
               WHERE "projectId" = $2 AND "userId" = $3 AND "eventType" = $4 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(NOTICE_EVENT_TYPE)
    .bind(slack)
    .bind(teams)
    .bind(mattermost)
    .execute(pool)
    .await?;
    Ok(())
}

/// `startTelling`: this run tells the person of the row, unless another run took it.
async fn start_telling(
    pool: &PgPool,
    row_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let started = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = 'Sending', "attemptedAt" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = 'Pending'"#,
    )
    .bind(row_id)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(started.rows_affected() == 1)
}

/// `finishTelling`: how telling the person ended.
async fn finish_telling(
    pool: &PgPool,
    row_id: Uuid,
    status: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = $2, "attemptedAt" = $3, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = 'Sending'"#,
    )
    .bind(row_id)
    .bind(status)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// `giveUpTelling`: the people of the rows are not told.
async fn give_up_telling(
    pool: &PgPool,
    row_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    if row_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = 'Failed', "attemptedAt" = $2, "updatedAt" = NOW()
           WHERE "_id" = ANY($1) AND "status" = 'Pending'"#,
    )
    .bind(row_ids)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// `CloudBudgetNotices.tell`: each person of the delivery told, once - their setting seeded
/// first for one who has none; one person's failure is nobody else's. Returns how many were
/// told.
pub async fn tell(deps: &ExecutorDeps, delivery: &Delivery, facts: &NoticeFacts) -> u64 {
    let service = UserNotificationService::from_executor_deps(deps);
    let mut told = 0u64;
    for (row_id, user_id) in &delivery.to_tell {
        if let Some(row_id) = row_id {
            match start_telling(&deps.pool, *row_id, Utc::now()).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    tracing::error!(
                        budget_id = %facts.budget_id,
                        user_id = %user_id,
                        error = %err,
                        "Could not say that this run is telling an owner of {NOTICE_KIND}. They are told by a later run."
                    );
                    one_failed("notices to owners", &err);
                    continue;
                }
            }
        }
        let sent = send_notice(&deps.pool, &service, facts, *user_id).await;
        if let Err(err) = &sent {
            tracing::error!(
                budget_id = %facts.budget_id,
                user_id = %user_id,
                error = %err,
                "Telling an owner of {NOTICE_KIND} failed"
            );
            one_failed("notices to owners", &err);
        }
        let is_sent = sent.is_ok();
        if let Some(row_id) = row_id {
            let status = if is_sent { "Sent" } else { "Failed" };
            if let Err(err) = finish_telling(&deps.pool, *row_id, status, Utc::now()).await {
                tracing::error!(
                    budget_id = %facts.budget_id,
                    user_id = %user_id,
                    error = %err,
                    "Could not record how telling an owner of {NOTICE_KIND} ended. They are not told again."
                );
            }
        }
        if is_sent {
            told += 1;
        }
    }
    told
}

/// One person told: their setting seeded, then the notice sent on each channel it has on.
async fn send_notice(
    pool: &PgPool,
    service: &UserNotificationService,
    facts: &NoticeFacts,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    ensure_notice_setting(pool, facts.project_id, user_id).await?;
    service
        .start_user_notification(&notice_request(facts, user_id))
        .await?;
    Ok(())
}

/// A notice a stopped run left to be told (`findLeftPartWay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftPartWay {
    /// The budget's project.
    pub project_id: Uuid,
    /// The budget.
    pub budget_id: Uuid,
    /// The window and threshold.
    pub occurrence: i32,
}

/// `findLeftPartWay`: the notices with people still `Pending` since a run that stopped.
pub async fn find_left_part_way(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<LeftPartWay>, sqlx::Error> {
    let attempted_before = now - Duration::minutes(RESUME_AFTER_MINUTES);
    let rows = sqlx::query(
        r#"SELECT "projectId", "eventId", "occurrence" FROM "OwnerNotificationDelivery"
           WHERE "status" = 'Pending' AND "kind" = $1 AND "attemptedAt" <= $2
           GROUP BY "kind", "projectId", "resourceId", "eventId", "occurrence"
           ORDER BY MIN("attemptedAt") ASC
           LIMIT $3"#,
    )
    .bind(NOTICE_KIND)
    .bind(attempted_before)
    .bind(TAKEN_UP_PER_RUN_AT_MOST)
    .fetch_all(pool)
    .await?;
    let mut left = Vec::with_capacity(rows.len());
    for row in rows {
        left.push(LeftPartWay {
            project_id: row.try_get("projectId")?,
            budget_id: row.try_get("eventId")?,
            occurrence: row.try_get("occurrence")?,
        });
    }
    Ok(left)
}

/// `takeUpLeftPartWay`: this run takes the notice's `Pending` people up, counting another
/// attempt of each; those three runs set out to tell are given up on. Returns the delivery
/// of the rest.
pub async fn take_up(
    pool: &PgPool,
    left: &LeftPartWay,
    now: DateTime<Utc>,
) -> Result<Delivery, sqlx::Error> {
    let attempted_before = now - Duration::minutes(RESUME_AFTER_MINUTES);
    let rows = sqlx::query(
        r#"WITH "written" AS (
               UPDATE "OwnerNotificationDelivery"
               SET "attempts" = "attempts" + 1, "attemptedAt" = $5, "updatedAt" = NOW()
               WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3
                 AND "status" = 'Pending' AND "attemptedAt" <= $4
               RETURNING "_id", "userId", "attempts", "createdAt"
           )
           SELECT "_id", "userId", "attempts" FROM "written" ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(NOTICE_KIND)
    .bind(left.budget_id)
    .bind(left.occurrence)
    .bind(attempted_before)
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut exhausted = Vec::new();
    let mut to_tell = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let user: Uuid = row.try_get("userId")?;
        let attempts: i32 = row.try_get("attempts")?;
        if attempts > ATTEMPTS_AT_MOST {
            exhausted.push(id);
        } else {
            to_tell.push((Some(id), user));
        }
    }
    if !exhausted.is_empty() {
        give_up_telling(pool, &exhausted, now).await?;
        tracing::error!(
            budget_id = %left.budget_id,
            owners = exhausted.len(),
            "Gave up telling owners of {NOTICE_KIND}: each of the {ATTEMPTS_AT_MOST} runs that set out to tell them stopped before it did."
        );
    }
    // A person whose user is gone is not told (`deliveryOf`).
    if !to_tell.is_empty() {
        let user_ids: Vec<Uuid> = to_tell.iter().map(|(_, user)| *user).collect();
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&user_ids)
        .fetch_all(pool)
        .await?;
        let gone: Vec<Uuid> = to_tell
            .iter()
            .filter(|(_, user)| !found.contains(user))
            .filter_map(|(row, _)| *row)
            .collect();
        if !gone.is_empty() {
            tracing::warn!(
                budget_id = %left.budget_id,
                owners = gone.len(),
                "Not telling owner(s) of {NOTICE_KIND}: their user is gone."
            );
            give_up_telling(pool, &gone, now).await?;
            to_tell.retain(|(_, user)| found.contains(user));
        }
    }
    Ok(Delivery {
        project_id: left.project_id,
        budget_id: left.budget_id,
        occurrence: left.occurrence,
        to_tell,
    })
}

/// `giveUp`: the delivery's people are not told - the budget is gone, or turned off.
pub async fn give_up(
    pool: &PgPool,
    delivery: &Delivery,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let rows: Vec<Uuid> = delivery
        .to_tell
        .iter()
        .filter_map(|(row, _)| *row)
        .collect();
    if !rows.is_empty() {
        tracing::warn!(
            budget_id = %delivery.budget_id,
            owners = rows.len(),
            "Not telling owner(s) of {NOTICE_KIND}: {reason}."
        );
    }
    give_up_telling(pool, &rows, now).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_notifications::email_templates::{render_email, EmailRenderSettings};

    /// What a budget told in its window: the shares, and whether it is on course to be passed.
    fn told(thresholds: &[f64], projection: bool) -> AlertState {
        AlertState {
            month: "2026-11".to_string(),
            told_of: None,
            thresholds: thresholds.to_vec(),
            projection,
            anomalies: Vec::new(),
            alert_ids: Vec::new(),
        }
    }

    /// The notice that a budget with these alerts passed 80%.
    fn passed_80_percent(alerts: BudgetAlerts) -> NoticeFacts {
        NoticeFacts {
            budget_id: Uuid::nil(),
            project_id: Uuid::nil(),
            budget_name: "Production".to_string(),
            project_name: "Acme".to_string(),
            threshold: "80".to_string(),
            title: "Cloud budget \"Production\" passed 80%".to_string(),
            description: "This month's cloud spend is high.".to_string(),
            root_cause: None,
            alerts,
            budget_link: budget_link("https://oneuptime.example", Uuid::nil(), Uuid::nil()),
        }
    }

    /// What that notice says on each channel. The chats say what the text does.
    fn on_each_channel(
        alerts: BudgetAlerts,
    ) -> Result<[(&'static str, String); 4], Box<dyn std::error::Error>> {
        let request = notice_request(&passed_80_percent(alerts), Uuid::nil());
        let settings = EmailRenderSettings::default();
        let email = render_email(&request.email_envelope, &settings, true)?;
        Ok([
            ("email", email.body),
            ("text", request.sms_message),
            ("call", request.call_message),
            ("push", request.push_body),
        ])
    }

    #[test]
    fn a_window_and_threshold_are_one_occurrence() {
        assert_eq!(occurrence("2026-11", 80.0), 2_026_110_080);
        assert_eq!(occurrence("2026-10/3", 100.0), 2_026_100_100);
        assert_eq!(threshold_of_occurrence(2_026_110_080), 80.0);
    }

    #[test]
    fn a_notice_reads_as_node_writes_it() {
        let alerts = BudgetAlerts::of(&[80.0, 100.0], true, &told(&[80.0], false));
        let request = notice_request(&passed_80_percent(alerts), Uuid::nil());
        assert_eq!(
            request.email_envelope.subject,
            "[Cloud Budget] Cloud budget \"Production\" passed 80%"
        );
        assert_eq!(
            request.sms_message,
            "OneUptime: Cloud budget \"Production\" passed 80%. This month's cloud spend is high. No alert was raised: the budget raises one at 100%, and when it is on course to be passed. Turn off in User Settings > Notification Settings."
        );
        assert_eq!(
            request.push_body,
            "This month's cloud spend is high. Tap to see the budget."
        );
        assert_eq!(
            request.push_url.as_deref(),
            Some("https://oneuptime.example/dashboard/00000000-0000-0000-0000-000000000000/cloud/budgets/00000000-0000-0000-0000-000000000000")
        );
        assert_eq!(
            request.email_envelope.vars.get("threshold"),
            Some(&json!("80%"))
        );
    }

    #[test]
    fn a_notice_promises_the_alerts_that_its_budget_raises_and_no_other(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // The shares it alerts at, whether it does when on course to be passed, what its notice
        // says, and what that does not.
        for (shares, on_projection, says, never) in [
            (
                [80.0, 120.0],
                true,
                "one at 120%, and when it is on course to be passed",
                "at 100%",
            ),
            ([80.0, 120.0], false, "raises one at 120%", "on course"),
            (
                [50.0, 80.0],
                true,
                "one when it is on course to be passed, but none at 100%",
                "raises one at",
            ),
            ([50.0, 80.0], false, "none follows at 100%", "raises one"),
        ] {
            let alerts = BudgetAlerts::of(&shares, on_projection, &told(&[80.0], false));
            for (channel, words) in on_each_channel(alerts)? {
                if channel == "push" {
                    assert!(!words.contains("alert"), "{words}");
                    continue;
                }
                assert!(words.contains("No alert was raised"), "{channel}: {words}");
                assert!(words.contains(says), "{channel} of {shares:?}: {words}");
                assert!(!words.contains(never), "{channel} of {shares:?}: {words}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_notice_says_on_every_channel_that_an_alert_was_raised(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let on_course = "An alert was raised that the budget is on course to be passed";
        for (shares, told, raised, next) in [
            (
                [80.0, 100.0],
                told(&[80.0], true),
                on_course,
                "raises another at 100%",
            ),
            (
                [50.0, 80.0],
                told(&[50.0, 80.0], true),
                on_course,
                "None follows at 100%",
            ),
            // More was spent while the notice was still to be told.
            (
                [100.0, 120.0],
                told(&[80.0, 100.0], true),
                "An alert was raised at 100%",
                "raises another at 120%",
            ),
        ] {
            for (channel, words) in on_each_channel(BudgetAlerts::of(&shares, true, &told))? {
                assert!(words.contains(raised), "{channel} of {shares:?}: {words}");
                assert!(words.contains(next), "{channel} of {shares:?}: {words}");
                assert!(!words.contains("No alert was raised"), "{channel}: {words}");
            }
        }
        let no_other = BudgetAlerts::of(&[80.0, 100.0], true, &told(&[80.0, 100.0], true));
        assert_eq!(no_other.sentence(), "An alert was raised at 100%.");
        Ok(())
    }

    #[tokio::test]
    async fn cloud_budgets_notices_plan_tell_give_up_and_errors_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let bid = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'BudNot', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("bn-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'budnot@example.test', 'Bud User', $2, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(format!("bnu-{}", uid.simple()))
        .execute(&pool)
        .await?;

        // Empty owners -> empty plan
        assert!(plan(&pool, pid, bid, "2026-11", 80.0, &[], now)
            .await
            .to_tell
            .is_empty());

        // Real plan + tell (seeds UserNotificationSetting + transitions Pending -> Sending -> Sent/Failed)
        let delivery = plan(&pool, pid, bid, "2026-11", 80.0, &[uid, uid], now).await;
        assert_eq!(delivery.to_tell.len(), 1);
        let service = std::sync::Arc::new(ou_db_pg::PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: std::sync::Arc<dyn ou_cache::CacheBackend> =
            std::sync::Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);
        let facts = NoticeFacts {
            budget_id: bid,
            project_id: pid,
            budget_name: "Prod".into(),
            project_name: "BudNot".into(),
            threshold: "80".into(),
            title: "Budget passed 80%".into(),
            description: "High spend".into(),
            root_cause: Some("EC2".into()),
            alerts: BudgetAlerts::of(&[80.0, 100.0], true, &told(&[80.0], false)),
            budget_link: budget_link("https://oneuptime.test", pid, bid),
        };
        let _ = tell(&deps, &delivery, &facts).await;
        // Calling tell again skips already-taken row (start_telling returns Ok(false))
        assert_eq!(tell(&deps, &delivery, &facts).await, 0);

        // Second occurrence planned then given up via give_up() + empty give_up_telling
        let delivery2 = plan(&pool, pid, bid, "2026-11", 90.0, &[uid], now).await;
        give_up(&pool, &delivery2, "budget deleted", now).await?;
        give_up_telling(&pool, &[], now).await?;

        // Closed pool covers plan & tell error logging arms cleanly
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let fallback = plan(&closed, pid, bid, "2026-12", 80.0, &[uid], now).await;
        assert_eq!(fallback.to_tell, vec![(None, uid)]);
        let closed_deps = ExecutorDeps::new(
            closed,
            std::sync::Arc::clone(&deps.service),
            std::sync::Arc::clone(&deps.cache),
        );
        assert_eq!(tell(&closed_deps, &delivery, &facts).await, 0);
        assert_eq!(tell(&closed_deps, &fallback, &facts).await, 0);
        Ok(())
    }
}
