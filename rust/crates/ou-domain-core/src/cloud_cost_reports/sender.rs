//! Sending a cost report (`CloudCostReportSender`): to each person it names
//! and each member of each team it names, through their own notification
//! settings and as each may read the costs; to each cost group's team, its
//! group's section; and to its addresses outside the project, its Slack
//! channels and its Microsoft Teams channels, read as the Cloud admin who
//! set them.
//!
//! Whoever may not read the project's costs - who left it, or holds no role
//! that reads them - gets nothing, and the send says so. What one reader
//! is sent is worked out once for everyone who may read as much.

use super::channels::{chat_blocks, ChannelPost};
use super::content::{build, BuildRequest, ReportContent, Sources, StoredReport};
use super::email::{report_email, ReportEmail};
use super::run::{Reader, Run};
use super::words::{
    write_report, ReportText, REPORT_GROUP_SECTION, REPORT_WHY_ADDRESS, REPORT_WHY_GROUP,
    REPORT_WHY_MEMBER,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_analytics_api::cloud_cost::reader::cloud_cost_table;
use ou_analytics_api::AnalyticsApiError;
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{InteractionProps, PermissionScope};
use ou_i18n::ServerTranslator;
use ou_model_hooks::cloud_cost_report::{holds_any_of, is_project_member, may_send_outside};
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_channel_posts::{ChannelResult, NoTeam};
use ou_workers::begun_notices::BegunNotice;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::BrandingSource;
use ou_workers::executors::workspace_summaries::workspace_bot_posts_of;
use ou_workers::owner_words::PUSH_TAG_VAR;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use ou_workers::ExecutorDeps;
use serde::Serialize;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most people one send reaches (`CLOUD_COST_REPORT_MAX_PEOPLE`).
pub const REPORT_MAX_PEOPLE: usize = 200;

/// The notification setting a report is sent through
/// (`SEND_CLOUD_COST_REPORT_NOTIFICATION`).
pub const CLOUD_COST_REPORT_EVENT: &str =
    "Send the cloud cost reports sent to me or to a team I am on";

/// What a send of a report that is gone says.
const WHAT_REPORT_NOT_FOUND_SAYS: &str = "The report was not found.";

/// What a send says of its addresses and channels when their report cannot be read.
const OUTSIDE_NOT_READ: &str = "The report for its addresses and channels could not be read.";

/// Why someone or somewhere was not sent the report (`CloudCostReportSkipReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SkipReason {
    /// Left the project, or may not read its cloud costs.
    #[serde(rename = "may-not-read")]
    MayNotRead,
    /// Past the most people one send reaches.
    #[serde(rename = "too-many-people")]
    TooManyPeople,
    /// Addresses and channels no Cloud admin set.
    #[serde(rename = "no-outside-setter")]
    NoOutsideSetter,
    /// The Cloud admin who set them may no longer send outside the project.
    #[serde(rename = "outside-setter-may-not")]
    OutsideSetterMayNot,
    /// The channel's workspace did not take the message.
    #[serde(rename = "not-posted")]
    NotPosted,
    /// The Microsoft Teams team its channels are in is not known.
    #[serde(rename = "teams-team-unknown")]
    TeamsTeamUnknown,
}

/// Someone or somewhere a send left out, and why (`CloudCostReportSkip`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Skip {
    /// Who, or which address or channel.
    pub who: String,
    /// Why.
    pub reason: SkipReason,
    /// What the workspace said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What a send did (`CloudCostReportSendResult`), kept as the report's
/// `lastSendResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendResult {
    /// When it was sent for.
    pub sent_at: String,
    /// The first day it covered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// The last day it covered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_day: Option<String>,
    /// The people sent the whole report.
    pub people: u64,
    /// The people sent their team's cost group's section.
    pub group_sections: u64,
    /// The addresses outside the project emailed.
    pub addresses: u64,
    /// The channels posted in.
    pub channels: u64,
    /// Who was left out, and why.
    pub skipped: Vec<Skip>,
    /// What failed.
    pub errors: Vec<String>,
}

impl SendResult {
    pub(super) fn new(at: DateTime<Utc>) -> Self {
        Self {
            sent_at: at.to_rfc3339_opts(SecondsFormat::Millis, true),
            ..Self::default()
        }
    }

    /// Whether it reached anyone (`isCloudCostReportDelivered`).
    pub fn is_delivered(&self) -> bool {
        self.people + self.group_sections + self.addresses + self.channels > 0
    }

    /// Counts a channel the report was posted in, or keeps why it was not.
    pub(super) fn count_channel(&mut self, posted: ChannelResult) {
        if posted.is_posted {
            self.channels += 1;
        } else {
            self.skip(posted.channel_name, SkipReason::NotPosted, posted.reason);
        }
    }

    fn skip(&mut self, who: impl Into<String>, reason: SkipReason, detail: Option<String>) {
        self.skipped.push(Skip {
            who: who.into(),
            reason,
            detail,
        });
    }
}

/// A person a report goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Person {
    id: String,
    name: String,
    email: String,
}

impl Person {
    /// What a send calls them: their name, else their address, else their ID.
    fn who(&self) -> String {
        [&self.name, &self.email, &self.id]
            .into_iter()
            .find(|text| !text.is_empty())
            .cloned()
            .unwrap_or_default()
    }
}

/// Someone a report goes to, and the cost group whose section they get.
#[derive(Debug, Clone)]
struct Audience {
    person: Person,
    group: Option<(String, String)>,
}

impl Audience {
    fn reader(&self) -> Reader<'_> {
        match &self.group {
            Some((group_id, _)) => Reader::Section(&self.person.id, group_id),
            None => Reader::Person(&self.person.id),
        }
    }
}

/// Whether `props` may read the project's costs (`mayReadCosts`): a member,
/// holding a role that reads them.
pub fn may_read_costs(props: &InteractionProps, project_id: &str) -> bool {
    let Ok(table) = cloud_cost_table() else {
        return false;
    };
    is_project_member(props, project_id)
        && holds_any_of(props, project_id, table.read_permissions())
}

/// What reads as much as `props` reads (`getAccessKey`): who is root or a
/// master admin, the person for a role that reaches what they own, and the
/// rows of their roles.
pub fn access_key(props: &InteractionProps, project_id: &str) -> String {
    let rows = props
        .tenant_access(project_id)
        .map(|access| access.permissions.clone())
        .unwrap_or_default();
    let mut canonical: Vec<String> = rows
        .iter()
        .map(|row| {
            let mut labels = row.label_ids.clone();
            labels.sort();
            json!([
                row.permission,
                row.scope.map(|scope| format!("{scope:?}")),
                row.team_id,
                row.is_block_permission,
                labels,
            ])
            .to_string()
        })
        .collect();
    canonical.sort();
    let reaches_owned = rows
        .iter()
        .any(|row| row.scope == Some(PermissionScope::Owned));
    json!({
        "isRoot": props.is_root,
        "isMasterAdmin": props.is_master_admin,
        "person": reaches_owned.then(|| props.user_id.clone().unwrap_or_default()),
        "rows": canonical,
    })
    .to_string()
}

/// A report's figures, read for whoever may read them.
#[derive(Debug, Clone)]
pub struct ReportReader {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    dashboard_url: String,
}

impl ReportReader {
    /// Reads reports from `pool`, their costs from `clickhouse`, and points
    /// their buttons at the Dashboard at `dashboard_url`.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        dashboard_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            dashboard_url: dashboard_url.into(),
        }
    }

    /// The database it reads.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn project_name(&self, project_id: &str) -> Result<String, sqlx::Error> {
        let Ok(id) = Uuid::parse_str(project_id) else {
            return Ok(String::new());
        };
        let name: Option<Option<String>> =
            sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(name.flatten().unwrap_or_default())
    }

    async fn build(
        &self,
        report: &StoredReport,
        project_name: &str,
        props: &InteractionProps,
        at: DateTime<Utc>,
        group_id: Option<&str>,
    ) -> Result<ReportContent, AnalyticsApiError> {
        build(
            Sources {
                pool: &self.pool,
                clickhouse: &self.clickhouse,
            },
            BuildRequest {
                report,
                project_name,
                props,
                at,
                group_id,
                dashboard_url: &self.dashboard_url,
            },
        )
        .await
    }

    /// What the report says for `props`, who asked for it in `project_id`
    /// (`readFor`): the Reports page's preview.
    pub async fn read_for(
        &self,
        report_id: &str,
        props: &InteractionProps,
        project_id: &str,
        at: DateTime<Utc>,
    ) -> Result<ReportContent, AnalyticsApiError> {
        let report = StoredReport::load(&self.pool, report_id)
            .await
            .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?
            .filter(|report| report.project_id.eq_ignore_ascii_case(project_id))
            .ok_or_else(|| {
                AnalyticsApiError::BadData(
                    "This report was not found. It may have been deleted.".to_string(),
                )
            })?;
        let project_name = self
            .project_name(project_id)
            .await
            .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?;
        self.build(&report, &project_name, props, at, None).await
    }
}

/// The language a person reads in (`UserLanguage.getLanguage`): English
/// when it cannot be told.
async fn language_of(pool: &PgPool, user_id: &str) -> ServerTranslator {
    let Ok(id) = Uuid::parse_str(user_id) else {
        return ServerTranslator::for_reader(None);
    };
    let language: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "language" FROM "User" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();
    ServerTranslator::for_reader(language.as_deref())
}

/// A copy of a report emailed to the person asking for it (`sendCopy`):
/// the address it went to.
pub async fn send_copy(
    reader: &ReportReader,
    mail: &MailService,
    report_id: &str,
    user_id: &str,
    props: &InteractionProps,
    project_id: &str,
    at: DateTime<Utc>,
) -> Result<String, AnalyticsApiError> {
    let email: Option<String> = match Uuid::parse_str(user_id) {
        Ok(id) => sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(reader.pool())
        .await
        .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?
        .flatten(),
        Err(_) => None,
    };
    let Some(email) = email.filter(|email| !email.trim().is_empty()) else {
        return Err(AnalyticsApiError::BadData(
            "Your account has no email address to send the copy to.".to_string(),
        ));
    };
    let content = reader.read_for(report_id, props, project_id, at).await?;
    let translator = language_of(reader.pool(), user_id).await;
    let project_name = reader
        .project_name(project_id)
        .await
        .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?;
    let text = write_report(&content, &translator);
    let why = translator.translate_template(REPORT_WHY_MEMBER, &[("project", &project_name)]);
    let ReportEmail {
        envelope,
        attachments,
    } = report_email(&content, &text, &translator, &why);
    let mut options = EmailSendOptions {
        project_id: Some(project_id.to_string()),
        ..EmailSendOptions::default()
    };
    options.about.user_id = Some(user_id.to_string());
    mail.send(
        &OutgoingEmail {
            to_email: email.clone(),
            envelope,
            attachments,
            ..OutgoingEmail::default()
        },
        &options,
    )
    .await
    .map_err(|error| AnalyticsApiError::BadData(error.to_string()))?;
    Ok(email)
}

/// Sends reports: to people through their notification settings, to
/// addresses through the mail service, and to Slack and Microsoft Teams
/// channels as the project's bot.
#[derive(Clone)]
pub struct ReportSender {
    reader: ReportReader,
    mail: Arc<MailService>,
    notifications: UserNotificationService,
    posts: WorkspaceBotPosts,
    branding: Arc<dyn BrandingSource>,
}

impl std::fmt::Debug for ReportSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReportSender")
            .field("reader", &self.reader)
            .finish_non_exhaustive()
    }
}

impl ReportSender {
    /// The sender of a worker's jobs: its database, its ClickHouse, its mail
    /// service and notification channels, and what posts as projects' bots.
    /// Without ClickHouse there are no costs to send, which it says.
    pub fn from_executor_deps(deps: &ExecutorDeps) -> Result<Self, String> {
        let clickhouse = deps.clickhouse.clone().ok_or_else(|| {
            "Cloud cost reports read their costs from ClickHouse, which this worker was not given."
                .to_string()
        })?;
        Ok(Self {
            reader: ReportReader::new(
                deps.pool.clone(),
                clickhouse,
                format!("{}/dashboard", deps.public_base_url()),
            ),
            mail: deps.effective_mail_service(),
            notifications: UserNotificationService::from_executor_deps(deps),
            posts: deps
                .workspace_bot_posts
                .clone()
                .unwrap_or_else(|| workspace_bot_posts_of(deps)),
            branding: Arc::clone(&deps.branding),
        })
    }

    /// The database it reads and writes.
    pub fn pool(&self) -> &PgPool {
        &self.reader.pool
    }

    async fn people(&self, user_ids: &[String]) -> Result<Vec<Person>, sqlx::Error> {
        let mut people = Vec::new();
        for user_id in user_ids {
            let Ok(id) = Uuid::parse_str(user_id) else {
                continue;
            };
            let row = sqlx::query(
                r#"SELECT "_id"::text AS id, "name", "email" FROM "User"
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(self.pool())
            .await?;
            if let Some(row) = row {
                people.push(person_of(&row)?);
            }
        }
        Ok(people)
    }

    /// The accepted members of `team_ids` (`getUsersInTeams`), each once.
    async fn members_of(&self, team_ids: &[String]) -> Result<Vec<Person>, sqlx::Error> {
        let ids: Vec<Uuid> = team_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT u."_id"::text AS id, u."name", u."email" FROM "TeamMember" tm
            JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
            WHERE tm."teamId" = ANY($1) AND tm."hasAcceptedInvitation" = TRUE
                AND tm."deletedAt" IS NULL
            ORDER BY tm."createdAt" DESC, tm."_id" ASC"#,
        )
        .bind(&ids)
        .fetch_all(self.pool())
        .await?;
        let mut seen = HashSet::new();
        let mut people = Vec::new();
        for row in &rows {
            let person = person_of(row)?;
            if seen.insert(person.id.clone()) {
                people.push(person);
            }
        }
        Ok(people)
    }

    /// Who the report goes to (`getAudiences`): the people it names, the
    /// members of the teams it names, and for a cost view sent to its
    /// groups' teams, each group's team with its group's section - but not
    /// to anyone the whole report goes to - at most [`REPORT_MAX_PEOPLE`].
    async fn audiences(
        &self,
        report: &StoredReport,
        result: &mut SendResult,
    ) -> Result<Vec<Audience>, sqlx::Error> {
        let mut audiences: Vec<Audience> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut gets_whole: HashSet<String> = HashSet::new();
        let mut add = |audience: Audience, result: &mut SendResult| {
            let user_id = audience.person.id.clone();
            let key = match &audience.group {
                Some((group_id, _)) => format!("{user_id}|{group_id}"),
                None => user_id.clone(),
            };
            if user_id.is_empty()
                || seen.contains(&key)
                || (audience.group.is_some() && gets_whole.contains(&user_id))
            {
                return;
            }
            if audiences.len() >= REPORT_MAX_PEOPLE {
                let who = Some(audience.person.email.clone())
                    .filter(|email| !email.is_empty())
                    .unwrap_or(key);
                result.skip(who, SkipReason::TooManyPeople, None);
                return;
            }
            seen.insert(key);
            if audience.group.is_none() {
                gets_whole.insert(user_id);
            }
            audiences.push(audience);
        };
        for person in self.people(&report.recipient_user_ids).await? {
            add(
                Audience {
                    person,
                    group: None,
                },
                result,
            );
        }
        for person in self.members_of(&report.recipient_team_ids).await? {
            add(
                Audience {
                    person,
                    group: None,
                },
                result,
            );
        }
        if report.scope() == "CostView" && report.is_sent_to_group_teams {
            if let Some(view_id) = report
                .cloud_cost_view_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok())
            {
                let project_id = Uuid::parse_str(&report.project_id).unwrap_or_default();
                let groups = sqlx::query(
                    r#"SELECT "_id"::text AS id, "name", "teamId"::text AS team_id, "isShared"
                    FROM "CloudCostGroup"
                    WHERE "projectId" = $1 AND "cloudCostViewId" = $2 AND "deletedAt" IS NULL
                    ORDER BY "createdAt" DESC, "_id" ASC LIMIT 500"#,
                )
                .bind(project_id)
                .bind(view_id)
                .fetch_all(self.pool())
                .await?;
                for group in &groups {
                    let id: String = group.try_get("id")?;
                    let team_id: Option<String> = group.try_get("team_id")?;
                    let is_shared: Option<bool> = group.try_get("isShared")?;
                    let Some(team_id) = team_id.filter(|_| is_shared != Some(true)) else {
                        continue;
                    };
                    let name: Option<String> = group.try_get("name")?;
                    for person in self.members_of(&[team_id]).await? {
                        add(
                            Audience {
                                person,
                                group: Some((id.clone(), name.clone().unwrap_or_default())),
                            },
                            result,
                        );
                    }
                }
            }
        }
        Ok(audiences)
    }

    /// Sends the due report `notice` as it stood when it fell due (`send`),
    /// until `deadline`: to everyone it goes to whom no run before this one
    /// tried. What failed for one reader is said in the result, and the rest
    /// are still sent theirs. Those whose report cannot be read are left to
    /// the next run.
    pub(super) async fn go_on<'a>(
        &'a self,
        notice: &'a BegunNotice,
        deadline: Option<&'a JobDeadline>,
    ) -> Result<Run<'a>, sqlx::Error> {
        let mut run = Run::of(self.pool(), notice, deadline).await?;
        if let Err(error) = self.send(&mut run, notice).await {
            run.leave("The report could not be read.", error);
        }
        Ok(run)
    }

    /// [`Self::go_on`]. An error is one of the report as a whole.
    async fn send(&self, run: &mut Run<'_>, notice: &BegunNotice) -> Result<(), sqlx::Error> {
        let at = notice.due_at;
        let Some(report) = StoredReport::load(self.pool(), &notice.about.to_string())
            .await?
            .filter(|report| !report.project_id.is_empty())
        else {
            (run.result.errors).push(WHAT_REPORT_NOT_FOUND_SAYS.to_string());
            return Ok(());
        };
        let project_id = report.project_id.clone();
        let project_name = self.reader.project_name(&project_id).await?;
        let (window, _) = report.windows(at);
        let (start, last_day) = window.day_texts();
        run.result.start = Some(start);
        run.result.last_day = Some(last_day);
        let audiences = self.audiences(&report, &mut run.result).await?;
        let mut built: HashMap<String, Result<Arc<ReportContent>, String>> = HashMap::new();
        for audience in audiences {
            if run.is_out_of_time() {
                return Ok(());
            }
            let reader = audience.reader();
            if run.has_tried(reader) {
                continue;
            }
            let who = audience.person.who();
            let props =
                match props_of_person_in_project(self.pool(), &audience.person.id, &project_id)
                    .await
                {
                    Ok(props) => props,
                    Err(error) => {
                        run.leave_reader(&who, error);
                        continue;
                    }
                };
            if !may_read_costs(&props, &project_id) {
                run.result.skip(who, SkipReason::MayNotRead, None);
                continue;
            }
            let group_id = audience.group.as_ref().map(|(id, _)| id.as_str());
            let content = self
                .content_for(&mut built, &report, &project_name, &props, at, group_id)
                .await;
            let content = match content {
                Ok(content) => content,
                Err(error) => {
                    run.leave_reader(&who, error);
                    continue;
                }
            };
            if !run.takes(reader, &who).await {
                continue;
            }
            let group_name = audience.group.as_ref().map(|(_, name)| name.as_str());
            let sent = self.send_to_person(
                &report,
                &project_name,
                &audience.person,
                &content,
                group_name,
            );
            match sent.await {
                Ok(()) => run.reached(reader),
                // How they want to be told could not be read: nothing was sent.
                Err(error) => run.give_back(reader, &who, error).await,
            }
        }
        self.send_outside(&report, &project_name, at, &mut built, run)
            .await;
        Ok(())
    }

    /// What the report says for `props` (and `group_id`'s section): worked
    /// out once for everyone who reads as much (`buildFor`).
    async fn content_for(
        &self,
        built: &mut HashMap<String, Result<Arc<ReportContent>, String>>,
        report: &StoredReport,
        project_name: &str,
        props: &InteractionProps,
        at: DateTime<Utc>,
        group_id: Option<&str>,
    ) -> Result<Arc<ReportContent>, String> {
        let key = format!(
            "{}|{}",
            access_key(props, &report.project_id),
            group_id.unwrap_or_default()
        );
        if let Some(content) = built.get(&key) {
            return content.clone();
        }
        let content = self
            .reader
            .build(report, project_name, props, at, group_id)
            .await
            .map(Arc::new)
            .map_err(|error| error.to_string());
        built.insert(key, content.clone());
        content
    }

    async fn ensure_notification_setting(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                   "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
                   "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
                   "alertByCustomChannel", "createdByActorType"
               )
               SELECT $1, NOW(), NOW(), 1, $2, $3, $4::text,
                      TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE,
                      'System'
               WHERE NOT EXISTS (
                   SELECT 1 FROM "UserNotificationSetting"
                   WHERE "projectId" = $2 AND "userId" = $3 AND "eventType" = $4
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(CLOUD_COST_REPORT_EVENT)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Sends one person their report, or their group's section of it,
    /// through their notification settings (`sendToPerson`).
    async fn send_to_person(
        &self,
        report: &StoredReport,
        project_name: &str,
        person: &Person,
        content: &ReportContent,
        group_name: Option<&str>,
    ) -> Result<(), String> {
        let project_id = Uuid::parse_str(&report.project_id).map_err(|error| error.to_string())?;
        let user_id = Uuid::parse_str(&person.id).map_err(|error| error.to_string())?;
        let translator = language_of(self.pool(), &person.id).await;
        let mut text = write_report(content, &translator);
        let why = match group_name {
            Some(name) => {
                text.lead = format!(
                    "{} {}",
                    translator.translate_template(
                        REPORT_GROUP_SECTION,
                        &[("name", name), ("report", &content.report_name)],
                    ),
                    text.lead
                );
                translator.translate_template(
                    REPORT_WHY_GROUP,
                    &[("name", name), ("project", project_name)],
                )
            }
            None => translator.translate_template(REPORT_WHY_MEMBER, &[("project", project_name)]),
        };
        self.ensure_notification_setting(project_id, user_id)
            .await
            .map_err(|error| error.to_string())?;
        let ReportEmail {
            envelope,
            attachments,
        } = report_email(content, &text, &translator, &why);
        let request = report_notice(&report.id, (project_id, user_id), &text, envelope);
        self.notifications
            .send_user_notification_with_attachments(&request, &attachments)
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Sends the report to its addresses and channels, read as the Cloud
    /// admin who set them (`sendOutside`).
    async fn send_outside(
        &self,
        report: &StoredReport,
        project_name: &str,
        at: DateTime<Utc>,
        built: &mut HashMap<String, Result<Arc<ReportContent>, String>>,
        run: &mut Run<'_>,
    ) {
        let addresses = (report.email_addresses.iter()).map(|name| (Reader::Address(name), name));
        let slack = report.slack_channel_names.iter();
        let slack = slack.map(|name| (Reader::SlackChannel(name), name));
        let teams = report.microsoft_teams_channel_names.iter();
        let teams = teams.map(|name| (Reader::TeamsChannel(name), name));
        let everyone: Vec<String> = (addresses.chain(slack).chain(teams))
            .filter(|(reader, _)| !run.has_tried(*reader))
            .map(|(_, name)| name.clone())
            .collect();
        if everyone.is_empty() || run.is_out_of_time() {
            return;
        }
        let Some(setter) = report.outside_recipients_set_by_user_id.clone() else {
            for who in everyone {
                run.result.skip(who, SkipReason::NoOutsideSetter, None);
            }
            return;
        };
        let props = match props_of_person_in_project(self.pool(), &setter, &report.project_id).await
        {
            Ok(props) => props,
            Err(error) => {
                run.leave(OUTSIDE_NOT_READ, error);
                return;
            }
        };
        if !is_project_member(&props, &report.project_id)
            || !may_send_outside(&props, &report.project_id)
            || !may_read_costs(&props, &report.project_id)
        {
            for who in everyone {
                run.result.skip(who, SkipReason::OutsideSetterMayNot, None);
            }
            return;
        }
        let content = match self
            .content_for(built, report, project_name, &props, at, None)
            .await
        {
            Ok(content) => content,
            Err(error) => {
                run.leave(OUTSIDE_NOT_READ, error);
                return;
            }
        };
        let translator = language_of(self.pool(), &setter).await;
        let text = write_report(&content, &translator);
        let why = translator.translate_template(REPORT_WHY_ADDRESS, &[("project", project_name)]);
        let ReportEmail {
            envelope,
            attachments,
        } = report_email(&content, &text, &translator, &why);
        for address in &report.email_addresses {
            let reader = Reader::Address(address);
            if run.is_out_of_time() || !run.takes(reader, address).await {
                continue;
            }
            let options = EmailSendOptions {
                project_id: Some(report.project_id.clone()),
                ..EmailSendOptions::default()
            };
            let email = OutgoingEmail {
                to_email: address.clone(),
                envelope: envelope.clone(),
                attachments: attachments.clone(),
                ..OutgoingEmail::default()
            };
            match self.mail.send(&email, &options).await {
                Ok(()) => run.reached(reader),
                Err(error) => {
                    tracing::error!("Cloud cost report {} to {address}: {error}", report.id);
                    run.missed(reader, error.to_string()).await;
                }
            }
        }
        self.post_in_channels(report, &text, run).await;
    }

    /// Posts the report in each Slack and Microsoft Teams channel it names, and says of each
    /// why it was not. A Microsoft Teams team that is not found skips its channels.
    async fn post_in_channels(&self, report: &StoredReport, text: &ReportText, run: &mut Run<'_>) {
        let slack = &report.slack_channel_names;
        let teams: Vec<&String> = (report.microsoft_teams_channel_names.iter())
            .filter(|channel| !run.has_tried(Reader::TeamsChannel(channel)))
            .collect();
        let Ok(project_id) = Uuid::parse_str(&report.project_id) else {
            return;
        };
        if slack.is_empty() && teams.is_empty() {
            return;
        }
        let product_name = self
            .branding
            .product_name()
            .await
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "OneUptime".to_string());
        let blocks = chat_blocks(text);
        let message = ChannelPost {
            posts: &self.posts,
            project_id,
            blocks: &blocks,
            short_text: &text.short_text,
            product_name: &product_name,
        };
        for channel in slack {
            let reader = Reader::SlackChannel(channel);
            if run.is_out_of_time() || !run.takes(reader, channel).await {
                continue;
            }
            let posted = message.post_in(WorkspaceType::Slack, channel, None).await;
            match posted.reason {
                Some(reason) => run.missed(reader, reason).await,
                None => run.reached(reader),
            }
        }
        if teams.is_empty() {
            return;
        }
        let team_name = report.microsoft_teams_team_name.as_deref();
        let team = self
            .posts
            .teams_team_of(project_id, team_name.unwrap_or_default(), "report")
            .await;
        for channel in teams {
            match &team {
                Ok(Some(team_id)) => {
                    let reader = Reader::TeamsChannel(channel);
                    if run.is_out_of_time() || !run.takes(reader, channel).await {
                        continue;
                    }
                    let posted = message
                        .post_in(WorkspaceType::MicrosoftTeams, channel, Some(team_id))
                        .await;
                    match posted.reason {
                        Some(reason) => run.missed(reader, reason).await,
                        None => run.reached(reader),
                    }
                }
                Ok(None) => (run.result).skip(channel.clone(), SkipReason::TeamsTeamUnknown, None),
                Err(NoTeam::Unknown(reason)) => run.result.skip(
                    channel.clone(),
                    SkipReason::TeamsTeamUnknown,
                    Some(reason.clone()),
                ),
                Err(NoTeam::Failed(error)) => {
                    let what = format!("{channel}: Its Microsoft Teams team could not be read.");
                    run.leave(&what, error);
                }
            }
        }
    }
}

fn person_of(row: &sqlx::postgres::PgRow) -> Result<Person, sqlx::Error> {
    Ok(Person {
        id: row.try_get("id")?,
        name: row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default(),
        email: row
            .try_get::<Option<String>, _>("email")?
            .unwrap_or_default(),
    })
}

/// What `person`, a project and a user, is told of the report `report_id`: its `email`, and
/// `text` by their other methods.
fn report_notice(
    report_id: &str,
    person: (Uuid, Uuid),
    text: &ReportText,
    mut email: EmailEnvelope,
) -> SendUserNotificationRequest {
    // In a browser, the next report takes the place of this one, and of no other.
    let tag = json!(format!("cloud-cost-report-{report_id}"));
    email.vars.insert(PUSH_TAG_VAR.to_string(), tag);
    SendUserNotificationRequest {
        project_id: person.0,
        user_id: person.1,
        event_type: CLOUD_COST_REPORT_EVENT.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: email,
        sms_message: build_notification_sms(&format!("{} {}", text.short_text, text.costs_url)),
        call_message: text.short_text.clone(),
        push_title: text.title.clone(),
        push_body: text.short_text.clone(),
        push_url: Some(text.costs_url.clone()),
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::words::tests::written;
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, UserPermission, UserTenantAccessPermission};
    use ou_workers::begun_notices::BegunNoticeKind;

    fn props_with(rows: Vec<UserPermission>, user: &str) -> InteractionProps {
        let mut props = InteractionProps::for_user(user, Some("p1"));
        props.user_tenant_access_permission.insert(
            "p1".to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn row(permission: &str, scope: Option<PermissionScope>) -> UserPermission {
        UserPermission {
            permission: permission.to_string(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope,
            team_id: Some("t1".to_string()),
            team_name: None,
        }
    }

    #[test]
    fn people_who_read_as_much_share_one_build() {
        let viewer = |user: &str| props_with(vec![row("CloudViewer", None)], user);
        assert_eq!(
            access_key(&viewer("u1"), "p1"),
            access_key(&viewer("u2"), "p1")
        );
        let owner =
            |user: &str| props_with(vec![row("CloudViewer", Some(PermissionScope::Owned))], user);
        assert_ne!(
            access_key(&owner("u1"), "p1"),
            access_key(&owner("u2"), "p1")
        );
        assert_ne!(
            access_key(&viewer("u1"), "p1"),
            access_key(&props_with(vec![row("ProjectAdmin", None)], "u1"), "p1")
        );
    }

    /// A browser puts a notification in the place of the last one with the same tag.
    #[test]
    fn a_report_takes_the_place_only_of_the_same_report_in_a_browser() {
        let text = written(Vec::new(), "en");
        let tag_of = |report: &str| {
            let person = (Uuid::nil(), Uuid::nil());
            let notice = report_notice(report, person, &text, EmailEnvelope::default());
            notice.email_envelope.vars.get(PUSH_TAG_VAR).cloned()
        };
        assert_eq!(tag_of("rep-1"), Some(json!("cloud-cost-report-rep-1")));
        assert_ne!(tag_of("rep-1"), tag_of("rep-2"));
    }

    #[test]
    fn a_send_counts_as_delivered_when_it_reached_anyone() {
        let mut result = SendResult::new(Utc::now());
        assert!(!result.is_delivered());
        result.skip("a@example.com", SkipReason::NoOutsideSetter, None);
        assert!(!result.is_delivered());
        result.channels = 1;
        assert!(result.is_delivered());
        let json = serde_json::to_value(&result).unwrap_or_default();
        assert_eq!(json["skipped"][0]["reason"], "no-outside-setter");
        assert!(json["skipped"][0].get("detail").is_none());
        assert!(json.get("start").is_none());
        assert_eq!(json["groupSections"], 0);
    }

    #[test]
    fn coverage_push_person_who_and_channel_counting() {
        let named = Person {
            id: "u1".to_string(),
            name: "Alice".to_string(),
            email: "alice@example.com".to_string(),
        };
        assert_eq!(named.who(), "Alice");
        let email_only = Person {
            id: "u2".to_string(),
            name: String::new(),
            email: "bob@example.com".to_string(),
        };
        assert_eq!(email_only.who(), "bob@example.com");
        let id_only = Person {
            id: "u3".to_string(),
            name: String::new(),
            email: String::new(),
        };
        assert_eq!(id_only.who(), "u3");

        let mut res = SendResult::new(Utc::now());
        res.count_channel(ChannelResult {
            channel_name: "#ops".to_string(),
            channel_id: Some("C1".to_string()),
            thread_id: None,
            is_posted: true,
            reason: None,
        });
        res.count_channel(ChannelResult {
            channel_name: "#priv".to_string(),
            channel_id: None,
            thread_id: None,
            is_posted: false,
            reason: Some("not_in_channel".to_string()),
        });
        assert_eq!(res.channels, 1);
        assert_eq!(res.skipped.len(), 1);
        assert_eq!(res.skipped[0].reason, SkipReason::NotPosted);
    }

    /// What the first run of `report`, which is due at `now`, did.
    async fn one_run(
        sender: &ReportSender,
        report: Uuid,
        now: DateTime<Utc>,
    ) -> Result<SendResult, Box<dyn std::error::Error>> {
        let kind = BegunNoticeKind::CloudCostReport;
        let mut connection = sender.pool().acquire().await?;
        BegunNotice::begin(&mut connection, kind, report, now, now).await?;
        let notice = BegunNotice::next(sender.pool(), kind, now).await?;
        let notice = notice.ok_or("no report under way")?;
        assert_eq!(notice.about, report);
        Ok(sender.go_on(&notice, None).await?.result)
    }

    #[tokio::test]
    async fn coverage_push_report_sender_pg_ch_paths() -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let Some((_ch_db, ch)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&["CloudCostV1"]).await?
        else {
            return Ok(());
        };
        let svc = Arc::new(PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let deps_no_ch = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&svc),
            Arc::new(LocalCacheBackend::new(64)),
        );
        assert!(ReportSender::from_executor_deps(&deps_no_ch).is_err());

        let mut deps = deps_no_ch;
        deps.clickhouse = Some(ch.clone());
        let sender = ReportSender::from_executor_deps(&deps)?;
        assert!(format!("{sender:?}").contains("ReportSender"));
        let _ = sender.pool();

        let project_id = Uuid::new_v4();
        let owner_user_id = Uuid::new_v4();
        let viewer_user_id = Uuid::new_v4();
        let non_member_user_id = Uuid::new_v4();
        let owner_team_id = Uuid::new_v4();
        let group_team_id = Uuid::new_v4();
        let view_id = Uuid::new_v4();
        let group_id = Uuid::new_v4();
        let shared_group_id = Uuid::new_v4();
        let report_id = Uuid::new_v4();
        let report_no_setter_id = Uuid::new_v4();
        let report_unauth_setter_id = Uuid::new_v4();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'CostRepProj', $2, 1)"#)
            .bind(project_id)
            .bind(format!("cost-rep-{project_id}"))
            .execute(&pool)
            .await?;
        for (uid, name, email) in [
            (
                owner_user_id,
                "Owner",
                format!("owner-{owner_user_id}@example.com"),
            ),
            (
                viewer_user_id,
                "Viewer",
                format!("viewer-{viewer_user_id}@example.com"),
            ),
            (
                non_member_user_id,
                "Outsider",
                format!("outsider-{non_member_user_id}@example.com"),
            ),
        ] {
            sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#)
                .bind(uid)
                .bind(email)
                .bind(name)
                .bind(format!("user-{uid}"))
                .execute(&pool)
                .await?;
        }
        for (tid, name) in [(owner_team_id, "Owners"), (group_team_id, "GroupTeam")] {
            sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#)
                .bind(tid)
                .bind(project_id)
                .bind(name)
                .bind(format!("team-{tid}"))
                .execute(&pool)
                .await?;
        }
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, TRUE, 1), ($5, $2, $6, $7, TRUE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(owner_team_id)
        .bind(owner_user_id)
        .bind(Uuid::new_v4())
        .bind(group_team_id)
        .bind(viewer_user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "version")
               VALUES ($1, $2, $3, 'ProjectOwner', 1), ($4, $2, $5, 'ProjectMember', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(owner_team_id)
        .bind(Uuid::new_v4())
        .bind(group_team_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "CloudCostView" ("_id", "projectId", "name", "version") VALUES ($1, $2, 'EngView', 1)"#)
            .bind(view_id)
            .bind(project_id)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostGroup" ("_id", "projectId", "cloudCostViewId", "name", "order", "teamId", "isShared", "version")
               VALUES ($1, $2, $3, 'Core', 1, $4, FALSE, 1), ($5, $2, $3, 'Shared', 2, $4, TRUE, 1)"#,
        )
        .bind(group_id)
        .bind(project_id)
        .bind(view_id)
        .bind(group_team_id)
        .bind(shared_group_id)
        .execute(&pool)
        .await?;

        // Report 1: CostView + isSentToGroupTeams + email + slack + teams channels + authorized setter
        sqlx::query(
            r##"INSERT INTO "CloudCostReport" ("_id", "projectId", "name", "isEnabled", "scope", "cloudCostViewId", "period", "recurringInterval", "isSentToGroupTeams", "emailAddresses", "slackChannelNames", "microsoftTeamsChannelNames", "microsoftTeamsTeamName", "outsideRecipientsSetByUserId", "version")
               VALUES ($1, $2, 'Weekly Cost', TRUE, 'CostView', $3, 'LastWeek', '{"intervalType":"Weeks","intervalCount":1}'::jsonb, TRUE, '["ext@example.com"]'::jsonb, '["#finops"]'::jsonb, '["General"]'::jsonb, 'MissingTeam', $4, 1)"##,
        )
        .bind(report_id)
        .bind(project_id)
        .bind(view_id)
        .bind(owner_user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostReportUser" ("cloudCostReportId", "userId") VALUES ($1, $2), ($1, $3)"#,
        )
        .bind(report_id)
        .bind(owner_user_id)
        .bind(non_member_user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostReportTeam" ("cloudCostReportId", "teamId") VALUES ($1, $2)"#,
        )
        .bind(report_id)
        .bind(owner_team_id)
        .execute(&pool)
        .await?;

        // Report 2: outside recipients with NO setter -> NoOutsideSetter
        sqlx::query(
            r#"INSERT INTO "CloudCostReport" ("_id", "projectId", "name", "isEnabled", "scope", "period", "recurringInterval", "emailAddresses", "version")
               VALUES ($1, $2, 'NoSetter', TRUE, 'AllAccounts', 'LastWeek', '{"intervalType":"Weeks","intervalCount":1}'::jsonb, '["ext2@example.com"]'::jsonb, 1)"#,
        )
        .bind(report_no_setter_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        // Report 3: outside recipients with unauthorized setter -> OutsideSetterMayNot
        sqlx::query(
            r#"INSERT INTO "CloudCostReport" ("_id", "projectId", "name", "isEnabled", "scope", "period", "recurringInterval", "emailAddresses", "outsideRecipientsSetByUserId", "version")
               VALUES ($1, $2, 'UnauthSetter', TRUE, 'AllAccounts', 'LastWeek', '{"intervalType":"Weeks","intervalCount":1}'::jsonb, '["ext3@example.com"]'::jsonb, $3, 1)"#,
        )
        .bind(report_unauth_setter_id)
        .bind(project_id)
        .bind(non_member_user_id)
        .execute(&pool)
        .await?;

        let now = Utc::now();
        // Missing report
        let missing = one_run(&sender, Uuid::new_v4(), now).await?;
        assert_eq!(missing.errors, vec![WHAT_REPORT_NOT_FOUND_SAYS.to_string()]);

        // Report 1 full send (hits audiences, team members, group sections, MayNotRead, send_to_person, send_outside, email, Slack & Teams channels)
        let r1 = one_run(&sender, report_id, now).await?;
        assert!(r1.start.is_some());
        assert!(r1
            .skipped
            .iter()
            .any(|s| s.reason == SkipReason::MayNotRead));

        // Report 2 -> NoOutsideSetter
        let r2 = one_run(&sender, report_no_setter_id, now).await?;
        assert!(r2
            .skipped
            .iter()
            .any(|s| s.reason == SkipReason::NoOutsideSetter));

        // Report 3 -> OutsideSetterMayNot
        let r3 = one_run(&sender, report_unauth_setter_id, now).await?;
        assert!(r3
            .skipped
            .iter()
            .any(|s| s.reason == SkipReason::OutsideSetterMayNot));

        // ReportReader & send_copy edge paths
        let reader = ReportReader::new(pool.clone(), ch, "https://example.test/dashboard");
        assert_eq!(reader.project_name("not-a-uuid").await?, "");
        assert!(reader
            .read_for(
                &Uuid::new_v4().to_string(),
                &InteractionProps::root(),
                &project_id.to_string(),
                now
            )
            .await
            .is_err());
        let mail = deps.effective_mail_service();
        assert!(send_copy(
            &reader,
            &mail,
            &report_id.to_string(),
            "not-a-uuid",
            &InteractionProps::root(),
            &project_id.to_string(),
            now
        )
        .await
        .is_err());
        let _ = send_copy(
            &reader,
            &mail,
            &report_id.to_string(),
            &owner_user_id.to_string(),
            &InteractionProps::root(),
            &project_id.to_string(),
            now,
        )
        .await;
        let _ = language_of(&pool, "not-a-uuid").await;
        let _ = sender.people(&["not-a-uuid".to_string()]).await?;
        assert!(sender.members_of(&[]).await?.is_empty());
        Ok(())
    }
}
