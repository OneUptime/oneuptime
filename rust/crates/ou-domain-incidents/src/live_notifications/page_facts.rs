//! What the words of a page ([`crate::page_words`]) tell besides its record's own content: why
//! it comes, who asked for it, and what its email lists.

use super::{LiveNotificationDispatcher, LoadedPageRow, PageContent};
use crate::page_words::call::{CallMessage, PageCall};
use crate::page_words::email::{EmailRecord, EpisodeMember};
use crate::page_words::open_since::{News, OpenSince};
use crate::page_words::{AskedFor, PageWords, PagedAgain};
use crate::policy_runs::acknowledgement_clocks::read_last_moves;
use crate::policy_runs::execute_pending::PendingRecordKind;
use chrono::{DateTime, Duration, Utc};
use ou_i18n::ServerTranslator;
use ou_markdown::series_labels::build_inline_summary;
use ou_notifications::subscriber_messages::DefaultNames;
use ou_workers::affected_resources;
use ou_workers::executors::owner_notifications::load_user_locale_prefs;
use serde_json::Value;
use sqlx::Row;
use std::fmt::Display;
use uuid::Uuid;

/// The most incidents or alerts of an episode that its email lists, the newest first: under the
/// list are the buttons, and many mail programs show the first 100 KB of an email only.
const MOST_MEMBERS_LISTED: usize = 25;
/// The most affected resources an email names.
const MOST_RESOURCES_NAMED: usize = 100;
/// For how many minutes a record is a new one to whoever is paged about it, and one that was
/// reopened pages because of that.
const NEW_FOR_MINUTES: i32 = 2;

/// What all messages of a page tell, read once for them.
#[derive(Debug, Clone)]
pub(super) struct PageFacts {
    kind: PendingRecordKind,
    record_id: Uuid,
    /// In the language of the person.
    translator: ServerTranslator,
    /// What the record's severity and state are called: a name OneUptime gives, in the person's
    /// language, and one the project gives, as it is.
    severity: String,
    state: String,
    again: Option<PagedAgain>,
    /// None for a record that is gone.
    open_since: Option<OpenSince>,
    asked_for: Option<AskedFor>,
    is_observer: bool,
}

/// What only the email of a page tells.
#[derive(Debug, Default)]
pub(super) struct EmailFacts {
    /// The names of all that the record affects. `None` when they could not be read.
    resources: Option<String>,
    members: Vec<EpisodeMember>,
    member_count: usize,
}

/// The record that `page` is about. None for a test page.
fn record_of(page: &LoadedPageRow) -> Option<(PendingRecordKind, Uuid)> {
    if page.is_test_page {
        return None;
    }
    [
        (PendingRecordKind::Incident, page.incident_id),
        (PendingRecordKind::Alert, page.alert_id),
        (PendingRecordKind::IncidentEpisode, page.incident_episode_id),
        (PendingRecordKind::AlertEpisode, page.alert_episode_id),
    ]
    .into_iter()
    .find_map(|(kind, id)| id.map(|id| (kind, id)))
}

/// What OneUptime calls the severities of a kind of record.
const fn severities_of(kind: PendingRecordKind) -> DefaultNames {
    match kind {
        PendingRecordKind::Incident | PendingRecordKind::IncidentEpisode => {
            DefaultNames::IncidentSeverities
        }
        PendingRecordKind::Alert | PendingRecordKind::AlertEpisode => DefaultNames::AlertSeverities,
    }
}

/// The table of the incidents or alerts that an episode of this kind holds, and the column of
/// their memberships that names it. None for a kind that holds no others.
const fn members_of(kind: PendingRecordKind) -> Option<(&'static str, &'static str)> {
    match kind {
        PendingRecordKind::Incident | PendingRecordKind::Alert => None,
        PendingRecordKind::IncidentEpisode => Some(("Incident", "incidentEpisodeId")),
        PendingRecordKind::AlertEpisode => Some(("Alert", "alertEpisodeId")),
    }
}

impl PageFacts {
    /// The language of the person.
    pub(super) fn language(&self) -> &'static str {
        self.translator.language()
    }

    pub(super) fn words<'a>(&'a self, content: &'a PageContent) -> PageWords<'a> {
        PageWords {
            translator: self.translator,
            kind: self.kind,
            number: &content.record_number,
            title: &content.record_title,
            project: &content.project_name,
            severity: &self.severity,
            again: self.again,
            open_since: self.open_since.as_ref(),
            asked_for: self.asked_for.as_ref(),
            is_observer: self.is_observer,
        }
    }

    /// What the call says in the translator's language, which who places it decides, as whether
    /// 3 resolves the record.
    pub(super) fn call(
        &self,
        content: &PageContent,
        translator: ServerTranslator,
        own: &CallMessage<'_>,
        takes_resolve_key: bool,
    ) -> PageCall {
        let severity = severities_of(self.kind).in_language(&content.severity_name, &translator);
        let words = PageWords {
            translator,
            severity: &severity,
            ..self.words(content)
        };
        let call = words.call(own);
        if takes_resolve_key {
            words.with_resolve_key(call)
        } else {
            call
        }
    }

    pub(super) fn email_record<'a>(
        &'a self,
        content: &'a PageContent,
        email: &'a EmailFacts,
    ) -> EmailRecord<'a> {
        EmailRecord {
            description: &content.record_description,
            root_cause: &content.root_cause,
            severity_color: &content.severity_color,
            state: &self.state,
            state_color: &content.state_color,
            resources: email.resources.as_deref(),
            members: &email.members,
            member_count: email.member_count,
        }
    }
}

/// The affected resources in one line: "Checkout API, web-1".
pub(crate) fn in_one_line(mut names: Vec<String>) -> String {
    if names.len() > MOST_RESOURCES_NAMED {
        names.truncate(MOST_RESOURCES_NAMED);
        names.push("…".to_string());
    }
    names.join(", ")
}

/// A page is never held up by what its email only lists: the email leaves that out.
fn not_read(what: &str, record_id: Uuid, error: &dyn Display) {
    tracing::warn!(%record_id, %error, "Could not read the {what} of a record for the email of its page, which goes out without them.");
}

impl LiveNotificationDispatcher {
    /// None for a test page and for a page about no record, whose words are their own.
    pub(super) async fn read_page_facts(
        &self,
        page: &LoadedPageRow,
        content: &PageContent,
    ) -> Result<Option<PageFacts>, sqlx::Error> {
        let Some((kind, record_id)) = record_of(page) else {
            return Ok(None);
        };
        let run = sqlx::query(
            r#"SELECT (run."triggeredByUserId" IS NOT NULL
                       AND run."triggeredByWorkflowId" IS NULL) AS "isByAPerson",
                      policy."name" AS "policyName",
                      policy."acknowledgementTimeoutInMinutes" AS "againAfterMinutes",
                      run."createdAt" AS "startedAt",
                      EXISTS (SELECT 1 FROM "ou_runs_for_new_severities" noted
                              WHERE noted."run_id" = run."_id") AS "isForNewSeverity",
                      level."order" AS "level", team."name" AS "teamName",
                      schedule."name" AS "scheduleName"
               FROM "OnCallDutyPolicyExecutionLog" run
               LEFT JOIN "OnCallDutyPolicy" policy
                 ON policy."_id" = run."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
               LEFT JOIN "OnCallDutyPolicyEscalationRule" level
                 ON level."_id" = $2 AND level."deletedAt" IS NULL
               LEFT JOIN "Team" team ON team."_id" = $3 AND team."deletedAt" IS NULL
               LEFT JOIN "OnCallDutyPolicySchedule" schedule
                 ON schedule."_id" = $4 AND schedule."deletedAt" IS NULL
               WHERE run."_id" = $1 AND run."deletedAt" IS NULL"#,
        )
        .bind(page.execution_log_id)
        .bind(page.escalation_rule_id)
        .bind(page.team_id)
        .bind(page.schedule_id)
        .fetch_optional(&self.pool)
        .await?;

        let is_again = content.page_again_number.is_some_and(|number| number > 0);
        let is_observer = content.is_observer_page && !is_again;
        let (mut again, mut asked_for) = (is_again.then(PagedAgain::default), None);
        let (mut started_at, mut is_for_new_severity) = (None, false);
        if let Some(run) = run {
            started_at = run.try_get::<Option<DateTime<Utc>>, _>("startedAt")?;
            is_for_new_severity = run.try_get("isForNewSeverity")?;
            let named = |column: &str| -> Result<String, sqlx::Error> {
                Ok(run
                    .try_get::<Option<String>, _>(column)?
                    .unwrap_or_default())
            };
            let after_minutes: Option<i32> = run.try_get("againAfterMinutes")?;
            if let Some(again) = &mut again {
                again.after_minutes = after_minutes
                    .and_then(|minutes| u32::try_from(minutes).ok())
                    .filter(|minutes| *minutes > 0);
            }
            let policy = named("policyName")?;
            // A policy without a name left to read is worded as one that OneUptime started, not
            // as somebody paging this person by name.
            let is_told = match page.policy_id {
                Some(_) => !is_observer && !policy.trim().is_empty(),
                None => true,
            };
            let is_by_a_person: bool = run.try_get("isByAPerson")?;
            if is_by_a_person && is_told && !is_again {
                asked_for = Some(AskedFor {
                    by: content.triggered_by_name.clone().unwrap_or_default(),
                    team: named("teamName")?,
                    schedule: named("scheduleName")?,
                    message: content.page_message.clone().unwrap_or_default(),
                    policy,
                    level: run.try_get("level")?,
                });
            }
        }

        let reader = load_user_locale_prefs(&self.pool, page.user_id).await;
        let translator = ServerTranslator::for_reader(reader.language.as_deref());
        let open_since = match self.read_began(kind, record_id).await? {
            Some((declared_at, is_new)) => {
                let record = (page.project_id, kind, record_id);
                let reopened_at = if is_new {
                    None
                } else {
                    self.read_reopened_at(record).await
                };
                let pages_for_that = reopened_at.zip(started_at).is_some_and(|(at, started_at)| {
                    started_at - at <= Duration::minutes(NEW_FOR_MINUTES.into())
                });
                let news = if is_for_new_severity {
                    Some(News::Severity)
                } else if is_new {
                    Some(News::Created)
                } else if pages_for_that {
                    Some(News::Reopened)
                } else {
                    None
                };
                Some(OpenSince {
                    at: reopened_at.unwrap_or(declared_at),
                    news,
                    timezone: reader.timezone,
                    clock_format: reader.clock_format,
                    paged_at: Utc::now(),
                })
            }
            None => None,
        };
        Ok(Some(PageFacts {
            kind,
            record_id,
            translator,
            severity: severities_of(kind).in_language(&content.severity_name, &translator),
            state: DefaultNames::IncidentStates.in_language(&content.state_name, &translator),
            again,
            open_since,
            asked_for,
            is_observer,
        }))
    }

    /// When a record began, and whether it is a new one still. None for one that is gone.
    async fn read_began(
        &self,
        kind: PendingRecordKind,
        record_id: Uuid,
    ) -> Result<Option<(DateTime<Utc>, bool)>, sqlx::Error> {
        let (table, began_at) = (kind.table(), kind.began_at_sql());
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT {began_at}, record."createdAt" >= NOW() - make_interval(mins => $2)
               FROM "{table}" record
               WHERE record."_id" = $1 AND record."deletedAt" IS NULL"#
        )))
        .bind(record_id)
        .bind(NEW_FOR_MINUTES)
        .fetch_optional(&self.pool)
        .await
    }

    /// When a record was reopened last, if it was resolved before.
    async fn read_reopened_at(
        &self,
        (project_id, kind, record_id): (Uuid, PendingRecordKind, Uuid),
    ) -> Option<DateTime<Utc>> {
        match read_last_moves(&self.pool, project_id, kind, record_id).await {
            Ok(moves) => moves.reopened_at,
            Err(error) => {
                tracing::warn!(%record_id, %error, "Could not read whether the record of a page was reopened: the page says since when it was declared.");
                None
            }
        }
    }

    /// What the email of a page tells of the record of `facts`: everything its "Affected
    /// Resources" card names, and the incidents or alerts of an episode.
    pub(super) async fn read_email_facts(
        &self,
        page: &LoadedPageRow,
        facts: &PageFacts,
    ) -> EmailFacts {
        let record_id = facts.record_id;
        let records = match self.records_in(facts).await {
            Ok(ids) => ids,
            Err(error) => {
                not_read("incidents or alerts", record_id, &error);
                return EmailFacts::default();
            }
        };
        let resources = match self.resource_names(page, facts.kind, &records).await {
            Ok(names) => Some(in_one_line(names)),
            Err(error) => {
                not_read("affected resources", record_id, &error);
                None
            }
        };
        let Some((table, _)) = members_of(facts.kind) else {
            return EmailFacts {
                resources,
                ..EmailFacts::default()
            };
        };
        let listed = records.get(..MOST_MEMBERS_LISTED).unwrap_or(&records);
        let members = match self.episode_members(page, table, listed).await {
            Ok(members) => members,
            Err(error) => {
                not_read("incidents or alerts", record_id, &error);
                Vec::new()
            }
        };
        EmailFacts {
            resources,
            members,
            member_count: records.len(),
        }
    }

    /// The names of all that the record of `facts` affects, in one line.
    pub(super) async fn read_resources(
        &self,
        page: &LoadedPageRow,
        facts: &PageFacts,
    ) -> Result<String, sqlx::Error> {
        let records = self.records_in(facts).await?;
        let names = self.resource_names(page, facts.kind, &records).await?;
        Ok(in_one_line(names))
    }

    /// The incident or alert that `facts` are of, or all that the episode holds.
    async fn records_in(&self, facts: &PageFacts) -> Result<Vec<Uuid>, sqlx::Error> {
        match members_of(facts.kind) {
            None => Ok(vec![facts.record_id]),
            Some((table, episode_column)) => {
                self.episode_member_ids(table, episode_column, facts.record_id)
                    .await
            }
        }
    }

    async fn resource_names(
        &self,
        page: &LoadedPageRow,
        kind: PendingRecordKind,
        record_ids: &[Uuid],
    ) -> Result<Vec<String>, sqlx::Error> {
        let (pool, project_id) = (&self.pool, page.project_id);
        match kind {
            PendingRecordKind::Incident | PendingRecordKind::IncidentEpisode => {
                let resources =
                    affected_resources::read_for_incidents(pool, project_id, record_ids).await?;
                Ok(affected_resources::names(&resources, None))
            }
            PendingRecordKind::AlertEpisode => {
                let resources =
                    affected_resources::read_for_alerts(pool, project_id, record_ids).await?;
                Ok(affected_resources::names(&resources, None))
            }
            PendingRecordKind::Alert => {
                let resources =
                    affected_resources::read_for_alerts(pool, project_id, record_ids).await?;
                // The series that a metric's alert is about stands in for its monitor.
                let series: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
                    r#"SELECT "seriesLabels" FROM "Alert" WHERE "_id" = ANY($1)"#,
                )
                .bind(record_ids)
                .fetch_optional(pool)
                .await?
                .flatten();
                let series = build_inline_summary(series.as_ref().and_then(Value::as_object));
                Ok(affected_resources::names(&resources, Some(&series)))
            }
        }
    }

    /// The incidents or alerts (`table`) of an episode, the newest first.
    async fn episode_member_ids(
        &self,
        table: &str,
        episode_column: &str,
        episode_id: Uuid,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let record_column = format!("{}Id", table.to_lowercase());
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT record."_id" FROM "{table}" record
               WHERE record."deletedAt" IS NULL AND record."_id" IN (
                   SELECT member."{record_column}" FROM "{table}EpisodeMember" member
                   WHERE member."{episode_column}" = $1 AND member."deletedAt" IS NULL)
               ORDER BY record."createdAt" DESC, record."_id""#
        )))
        .bind(episode_id)
        .fetch_all(&self.pool)
        .await
    }

    /// The incidents or alerts (`table`) `ids`, in their order.
    async fn episode_members(
        &self,
        page: &LoadedPageRow,
        table: &str,
        ids: &[Uuid],
    ) -> Result<Vec<EpisodeMember>, sqlx::Error> {
        let kind = table.to_lowercase();
        let monitors = if table == "Incident" {
            r#"SELECT linked."monitorId" FROM "IncidentMonitor" linked
               WHERE linked."incidentId" = record."_id""#
        } else {
            r#"SELECT record."monitorId""#
        };
        let rows: Vec<(Uuid, String, String, bool, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT record."_id",
                          COALESCE(NULLIF(BTRIM(record."{kind}NumberWithPrefix"), ''),
                                   '#' || record."{kind}Number"::text, ''),
                          COALESCE(record."title", ''), COALESCE(record."isPrivate", FALSE),
                          COALESCE(
                              (SELECT string_agg(monitor."name", ', ' ORDER BY monitor."name")
                               FROM "Monitor" monitor
                               WHERE monitor."deletedAt" IS NULL AND monitor."_id" IN ({monitors})),
                              '')
                   FROM "{table}" record WHERE record."_id" = ANY($1)
                   ORDER BY array_position($1, record."_id")"#
            )))
            .bind(ids)
            .fetch_all(&self.pool)
            .await?;
        let dashboard = format!(
            "{}/dashboard/{}/{kind}s",
            self.public_base_url.trim_end_matches('/'),
            page.project_id
        );
        let members = rows
            .into_iter()
            .map(|(id, number, title, is_private, monitors)| EpisodeMember {
                number,
                title,
                is_private,
                link: format!("{dashboard}/{id}"),
                monitors,
            });
        Ok(members.collect())
    }
}
