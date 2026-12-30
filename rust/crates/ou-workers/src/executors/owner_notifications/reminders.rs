//! What a reminder of a record that is still open goes by, beside the record itself: whom it is
//! for, what ends the reminders, and, for a scheduled maintenance event, when it starts.

use super::{date_for, format_open_duration, UserLocalePrefs};
use chrono::{DateTime, Duration, Utc};
use ou_i18n::figures::write_unit;
use ou_i18n::node_dates::date_for_reader;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// What ends a record's reminders: what the rule that sends them waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemindedUntil {
    /// The incident or alert is acknowledged.
    Acknowledged,
    /// The maintenance event starts.
    Started,
    /// The maintenance event has ended.
    Ended,
    /// The incident or alert is resolved, the maintenance event completed.
    Over,
}

/// A reminder of a record, to one of those who own it.
#[derive(Debug, Clone, Copy)]
pub struct OwnerReminder<'a> {
    /// Where the installation is.
    pub base_url: &'a str,
    /// The project.
    pub project_id: Uuid,
    /// The record that is still open.
    pub record_id: Uuid,
    /// Whom it is for.
    pub user_id: Uuid,
    /// Whether they are told as one of the project's owners, the record having none of its own.
    pub is_project_owner: bool,
    /// What ends the reminders.
    pub until: RemindedUntil,
    /// Now.
    pub now: DateTime<Utc>,
}

impl OwnerReminder<'_> {
    /// Adds to an email's variables why its reader gets it, and what ends the reminders where that
    /// is not the end of the record.
    pub(super) fn put_into(&self, vars: &mut Map<String, Value>) {
        let until = match self.until {
            RemindedUntil::Acknowledged => Some("untilAcknowledged"),
            RemindedUntil::Started => Some("untilStarted"),
            RemindedUntil::Ended => Some("untilEnded"),
            RemindedUntil::Over => None,
        };
        let is_owner = (!self.is_project_owner).then_some("isOwner");
        for name in is_owner.into_iter().chain(until) {
            vars.insert(name.to_string(), Value::String("true".to_string()));
        }
    }
}

/// When a maintenance event starts, or since when it is under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceStart {
    /// It starts then.
    Ahead(DateTime<Utc>),
    /// It has been under way since then: since its planned start, or since somebody started it
    /// before that.
    Since(DateTime<Utc>),
}

impl MaintenanceStart {
    /// How that is `now` with the event `event_id`; `None` when it is gone, or cannot be read.
    pub async fn of(pool: &PgPool, event_id: Uuid, now: DateTime<Utc>) -> Option<Self> {
        // The states an event is under way in are the built-in one and those placed after it.
        let (planned, moved_on_at): (DateTime<Utc>, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"WITH "line" AS (
                   SELECT COALESCE(t."startsAt", t."createdAt") AS "startsAt",
                          s."order" >= (
                              SELECT MIN("order") FROM "ScheduledMaintenanceState"
                              WHERE "projectId" = t."projectId" AND "isOngoingState"
                                AND "deletedAt" IS NULL
                          ) AS "isUnderWay"
                   FROM "ScheduledMaintenanceStateTimeline" t
                   JOIN "ScheduledMaintenanceState" s ON s."_id" = t."scheduledMaintenanceStateId"
                   WHERE t."scheduledMaintenanceId" = $1 AND t."deletedAt" IS NULL
               )
               SELECT "startsAt",
                      (SELECT MIN("startsAt") FROM "line"
                       WHERE "isUnderWay"
                         AND "startsAt" > ALL (
                             SELECT "startsAt" FROM "line" WHERE NOT "isUnderWay"))
               FROM "ScheduledMaintenance"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(event_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;
        let since = (planned <= now).then_some(planned).into_iter();
        let since = since.chain(moved_on_at).min();
        Some(since.map_or(Self::Ahead(planned), Self::Since))
    }
}

/// How long `length` is, to the minute, in the two largest units that say it: "2 hours",
/// "6 days, 3 hours". Each number is kept on its unit's line by a no-break space.
pub fn about_how_long(length: Duration) -> String {
    let minutes = u64::try_from((length.num_seconds() + 30).div_euclid(60)).unwrap_or(0);
    let units = [
        ("day", minutes / (24 * 60)),
        ("hour", minutes / 60 % 24),
        ("minute", minutes % 60),
    ];
    let units = units.iter().filter(|(_, amount)| *amount > 0).take(2);
    let said: Vec<String> = units
        .map(|(unit, amount)| write_unit(unit, *amount, "en"))
        .collect();
    if said.is_empty() {
        "less than a minute".to_string()
    } else {
        said.join(", ")
    }
}

/// How a reminder says where a maintenance event stands, on each channel.
#[derive(Debug)]
pub(super) struct Standing {
    /// What the email's subject says of the event.
    pub(super) subject: String,
    /// What the email's details say of it: the variables of its template.
    pub(super) details: [(&'static str, String); 2],
    /// What a text and a call say of it.
    pub(super) sentence: String,
    /// What a push notification's title says of it.
    pub(super) push_title: String,
    /// What a push notification says of it below.
    pub(super) push_body: String,
    /// What WhatsApp's approved sentence calls its state.
    pub(super) whatsapp_state: String,
    /// What WhatsApp's approved sentence says after "has been open for".
    pub(super) whatsapp_open_for: String,
}

impl Standing {
    /// How an event in the state `state`, planned at `planned_at`, stands `now`, for a reader with
    /// `prefs`.
    pub(super) fn of(
        start: MaintenanceStart,
        state: &str,
        planned_at: DateTime<Utc>,
        now: DateTime<Utc>,
        prefs: &UserLocalePrefs,
    ) -> Self {
        match start {
            MaintenanceStart::Ahead(at) => {
                let starts_in = about_how_long(at - now);
                let (zone, clock) = (prefs.timezone.as_deref(), prefs.clock_format.as_deref());
                let starts_at = date_for_reader(at, zone, clock, "en");
                Self {
                    subject: format!("starts in {starts_in}"),
                    sentence: format!("is still {state} and starts in {starts_in}, on {starts_at}"),
                    push_title: format!("starts in {starts_in}"),
                    push_body: format!("is still {state}. Starts in {starts_in}, on {starts_at}."),
                    whatsapp_state: format!("{state}, starts in {starts_in} ({starts_at}),"),
                    whatsapp_open_for: format!(
                        "{} since it was planned",
                        about_how_long(now - planned_at)
                    ),
                    details: [("startsIn", starts_in), ("startsAt", date_for(at, prefs))],
                }
            }
            MaintenanceStart::Since(at) => {
                let open_for = format_open_duration((now - at).num_seconds());
                Self {
                    subject: format!("is still {state}"),
                    sentence: format!("is still {state} and has been open for {open_for}"),
                    push_title: "is still open".to_string(),
                    push_body: format!("is still {state}. Open for {open_for}."),
                    whatsapp_state: state.to_string(),
                    whatsapp_open_for: open_for.clone(),
                    details: [
                        ("openDuration", open_for),
                        ("openedAt", date_for(at, prefs)),
                    ],
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::build_scheduled_maintenance_reminder_request_by_id;
    use super::*;
    use crate::test_helpers::seed_row;
    use ou_notifications::email_templates::render_email_template;
    use serde_json::json;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const MAINTENANCE: &str = "ScheduledMaintenanceOwnerUnresolvedReminder.hbs";

    fn time(text: &str) -> TestResult<DateTime<Utc>> {
        Ok(text.parse()?)
    }

    /// A database upgrade, planned on December 30 for three in the afternoon of January 5, and the
    /// states it goes through.
    struct Upgrade {
        pool: PgPool,
        project: String,
        event: String,
        states: Vec<(&'static str, String)>,
    }

    impl Upgrade {
        async fn new(pool: PgPool) -> TestResult<Self> {
            let project = seed_row(&pool, "", "Project", json!({ "name": "Acme" })).await?;
            let mut states = Vec::new();
            for (order, (name, flag)) in [
                ("Scheduled", Some("isScheduledState")),
                ("Confirmed", None),
                ("Ongoing", Some("isOngoingState")),
                ("Verifying", None),
                ("Ended", Some("isEndedState")),
            ]
            .into_iter()
            .enumerate()
            {
                let mut state = json!({ "name": name, "color": "#2563eb", "order": order + 1 });
                if let Some(flag) = flag {
                    state[flag] = json!(true);
                }
                let id = seed_row(&pool, &project, "ScheduledMaintenanceState", state).await?;
                states.push((name, id));
            }
            let event = json!({
                "title": "Database upgrade", "scheduledMaintenanceNumber": 12,
                "currentScheduledMaintenanceStateId": states[0].1,
                "createdAt": "2026-12-30T13:00:00Z",
                "startsAt": "2027-01-05T15:00:00Z", "endsAt": "2027-01-05T17:00:00Z",
            });
            let event = seed_row(&pool, &project, "ScheduledMaintenance", event).await?;
            let upgrade = Self {
                pool,
                project,
                event,
                states,
            };
            upgrade.moves("Scheduled", "2026-12-30T13:00:00Z").await?;
            Ok(upgrade)
        }

        /// It is in the state `name` from `at` on.
        async fn moves(&self, name: &str, at: &str) -> TestResult {
            let state = self.states.iter().find(|(state, _)| *state == name);
            let (_, state) = state.ok_or("no such state")?;
            let line = json!({
                "scheduledMaintenanceId": self.event, "scheduledMaintenanceStateId": state,
                "startsAt": at,
            });
            let timeline = "ScheduledMaintenanceStateTimeline";
            seed_row(&self.pool, &self.project, timeline, line).await?;
            sqlx::query(
                r#"UPDATE "ScheduledMaintenance"
                   SET "currentScheduledMaintenanceStateId" = $2::uuid WHERE "_id" = $1::uuid"#,
            )
            .bind(&self.event)
            .bind(state)
            .execute(&self.pool)
            .await?;
            Ok(())
        }

        async fn starts(&self, now: &str) -> TestResult<Option<MaintenanceStart>> {
            let event = Uuid::parse_str(&self.event)?;
            Ok(MaintenanceStart::of(&self.pool, event, time(now)?).await)
        }
    }

    #[test]
    fn a_wait_is_said_to_the_minute_in_its_two_largest_units() {
        for (seconds, said) in [
            (2 * 3600 - 20, "2\u{a0}hours"),
            (2 * 3600 - 60, "1\u{a0}hour, 59\u{a0}minutes"),
            (6 * 86_400 + 3 * 3600 + 1500, "6\u{a0}days, 3\u{a0}hours"),
            (86_400 + 300, "1\u{a0}day, 5\u{a0}minutes"),
            (59, "1\u{a0}minute"),
            (29, "less than a minute"),
            (0, "less than a minute"),
            (-90, "less than a minute"),
        ] {
            assert_eq!(about_how_long(Duration::seconds(seconds)), said);
        }
    }

    #[test]
    fn an_email_says_what_ends_its_reminders() -> TestResult {
        let incident = "IncidentOwnerUnresolvedReminder.hbs";
        let alert = "AlertOwnerUnresolvedReminder.hbs";
        for (template, until, ends, how) in [
            (
                incident,
                RemindedUntil::Acknowledged,
                "this incident is acknowledged",
                "acknowledge the incident",
            ),
            (
                incident,
                RemindedUntil::Over,
                "this incident is resolved",
                "resolve the incident",
            ),
            (
                alert,
                RemindedUntil::Acknowledged,
                "this alert is acknowledged",
                "acknowledge the alert",
            ),
            (
                alert,
                RemindedUntil::Over,
                "this alert is resolved",
                "resolve the alert",
            ),
            (
                MAINTENANCE,
                RemindedUntil::Started,
                "this maintenance event starts",
                "turn off reminders",
            ),
            (
                MAINTENANCE,
                RemindedUntil::Ended,
                "this maintenance event has ended",
                "end the event",
            ),
            (
                MAINTENANCE,
                RemindedUntil::Over,
                "this maintenance event is completed",
                "complete the event",
            ),
        ] {
            let reminder = OwnerReminder {
                base_url: "https://ou.test",
                project_id: Uuid::nil(),
                record_id: Uuid::nil(),
                user_id: Uuid::nil(),
                is_project_owner: false,
                until,
                now: Utc::now(),
            };
            let mut vars = Map::new();
            reminder.put_into(&mut vars);
            let html = render_email_template(template, &Value::Object(vars))?;
            let said: Vec<&str> = html
                .split("You will keep receiving these reminders until ")
                .skip(1)
                .collect();
            let [said] = said.as_slice() else {
                return Err(format!("{template}, {until:?}: {html}").into());
            };
            assert!(said.starts_with(ends), "{template}, {until:?}: {said}");
            assert!(said.contains(how), "{template}, {until:?}: {said}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_maintenance_is_under_way_from_its_planned_start_or_since_it_was_started_early(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let upgrade = Upgrade::new(pool).await?;
        let ahead = Some(MaintenanceStart::Ahead(time("2027-01-05T15:00:00Z")?));
        let since = |at: &str| -> TestResult<_> { Ok(Some(MaintenanceStart::Since(time(at)?))) };
        assert_eq!(upgrade.starts("2027-01-05T12:00:00Z").await?, ahead);
        upgrade.moves("Confirmed", "2027-01-05T12:10:00Z").await?;
        assert_eq!(upgrade.starts("2027-01-05T12:30:00Z").await?, ahead);

        // Started two hours early, and on to a state of the project's own.
        upgrade.moves("Ongoing", "2027-01-05T13:00:00Z").await?;
        let early = since("2027-01-05T13:00:00Z")?;
        assert_eq!(upgrade.starts("2027-01-05T13:20:00Z").await?, early);
        upgrade.moves("Verifying", "2027-01-05T13:30:00Z").await?;
        assert_eq!(upgrade.starts("2027-01-05T13:40:00Z").await?, early);
        assert_eq!(upgrade.starts("2027-01-05T15:30:00Z").await?, early);

        // Put back, it waits for its planned start again, which it is under way from.
        upgrade.moves("Scheduled", "2027-01-05T14:00:00Z").await?;
        assert_eq!(upgrade.starts("2027-01-05T14:10:00Z").await?, ahead);
        upgrade.moves("Ongoing", "2027-01-05T15:00:04Z").await?;
        let planned = since("2027-01-05T15:00:00Z")?;
        assert_eq!(upgrade.starts("2027-01-05T15:00:00Z").await?, planned);
        assert_eq!(upgrade.starts("2027-01-05T15:30:00Z").await?, planned);

        let gone = MaintenanceStart::of(&upgrade.pool, Uuid::new_v4(), Utc::now()).await;
        assert_eq!(gone, None);
        Ok(())
    }

    /// Until it starts, no channel says for how long it has been open, or that it started.
    #[tokio::test]
    async fn a_maintenance_is_told_with_its_start_until_it_starts() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let upgrade = Upgrade::new(pool).await?;
        let ana = json!({ "email": "ana@example.com" });
        let ben = json!({
            "email": "ben@example.com", "timezone": "Europe/Berlin", "clockFormat": "24-hour",
        });
        for (reader, at) in [
            (ana, "Jan 5, 2027, 3:00 PM UTC"),
            (ben, "Jan 5, 2027, 16:00 CET"),
        ] {
            let reader = seed_row(&upgrade.pool, "", "User", reader).await?;
            let mut reminder = OwnerReminder {
                base_url: "https://ou.test",
                project_id: Uuid::parse_str(&upgrade.project)?,
                record_id: Uuid::parse_str(&upgrade.event)?,
                user_id: Uuid::parse_str(&reader)?,
                is_project_owner: false,
                until: RemindedUntil::Over,
                now: time("2027-01-05T13:00:20Z")?,
            };
            let told = build_scheduled_maintenance_reminder_request_by_id(&upgrade.pool, &reminder);
            let told = told.await.ok_or("no reminder")?;
            let email = &told.email_envelope;
            let html = render_email_template(MAINTENANCE, &Value::Object(email.vars.clone()))?;
            let whatsapp = told.whatsapp.ok_or("no WhatsApp message")?.preview_text;
            let starts_in = "starts in 2\u{a0}hours";
            for said in ["has not started yet", "Starts In:", "Starts At:", at] {
                assert!(html.contains(said), "{said}: {html}");
            }
            let titles = [&email.subject, &told.push_title];
            let own_texts = [&told.sms_message, &told.call_message];
            for said in titles.into_iter().chain(own_texts) {
                assert!(said.contains(starts_in), "{said}");
            }
            // WhatsApp template parameters collapse whitespace (including NBSP) to plain spaces (#21870).
            assert!(whatsapp.contains("starts in 2 hours"), "{whatsapp}");
            for said in own_texts.into_iter().chain([&whatsapp, &told.push_body]) {
                assert!(said.contains(at), "{said}");
            }
            let own = [&told.sms_message, &told.call_message, &told.push_body];
            for said in titles.into_iter().chain(own).chain([&html]) {
                let said = said.to_lowercase();
                for wrong in ["open for", "still open", "started at"] {
                    assert!(!said.contains(wrong), "{wrong}: {said}");
                }
            }
            // WhatsApp lets no other sentence through than one that says it is open.
            let since = "has been open for 6 days since it was planned";
            assert!(whatsapp.contains(since), "{whatsapp}");

            // Once it has started, it reads as it always has.
            reminder.now = time("2027-01-05T15:20:00Z")?;
            let told = build_scheduled_maintenance_reminder_request_by_id(&upgrade.pool, &reminder);
            let told = told.await.ok_or("no reminder")?;
            let email = &told.email_envelope;
            let html = render_email_template(MAINTENANCE, &Value::Object(email.vars.clone()))?;
            for said in ["is still open and needs", "Open For:", "Started At:", at] {
                assert!(html.contains(said), "{said}: {html}");
            }
            assert!(!html.contains("Starts In:"), "{html}");
            let whatsapp = told.whatsapp.ok_or("no WhatsApp message")?.preview_text;
            for said in [&told.sms_message, &told.call_message] {
                let open_for = "has been open for 20\u{a0}minutes.";
                assert!(said.contains(open_for), "{said}");
            }
            assert!(
                whatsapp.contains("has been open for 20 minutes."),
                "{whatsapp}"
            );
            assert!(email.subject.contains("is still Scheduled"));
            assert!(told.push_title.ends_with("is still open"));
        }
        Ok(())
    }
}
