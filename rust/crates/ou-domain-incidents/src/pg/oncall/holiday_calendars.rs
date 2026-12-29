//! Holiday calendars, and what the reads of their links leave in them.

use super::rows::*;
use super::*;
use crate::state::{HOLIDAY_CALENDAR_READ_COOLDOWN, HOLIDAY_CALENDAR_READ_LEASE};
use sha2::{Digest, Sha256};

/// The holiday calendar `c` and its holidays, as [`CalendarRow`] reads them.
const CALENDAR_ROW: &str = r#"jsonb_build_object('id', c."_id", 'projectId', c."projectId", 'name', c."name",
       'calendarUrl', c."calendarUrl", 'calendarHost', c."calendarHost",
       'lastReadAt', c."lastReadAt", 'lastReadAttemptAt', c."lastReadAttemptAt",
       'lastReadError', c."lastReadError", 'lastReadHttpStatus', c."lastReadHttpStatus",
       'nextReadAt', c."nextReadAt",
       'holidays', COALESCE((SELECT jsonb_agg(jsonb_build_object('name', h."name",
           'startsOn', h."startsOn", 'endsOn', h."endsOn") ORDER BY h."startsOn", h."_id")
           FROM "Holiday" h WHERE h."holidayCalendarId" = c."_id" AND h."deletedAt" IS NULL), '[]'::jsonb))"#;

/// A holiday as it is stored: its first day, its last and its name.
type StoredHoliday = (String, String, String);

/// `holidays` as they are stored, in order.
fn in_order(holidays: &[HolidayDates]) -> Vec<StoredHoliday> {
    let mut stored: Vec<StoredHoliday> = holidays
        .iter()
        .map(|holiday| {
            let (starts_on, ends_on) = holiday_days(holiday);
            let name = holiday.name.as_deref().unwrap_or_default();
            (starts_on, ends_on, fit(name, 100))
        })
        .collect();
    stored.sort();
    stored
}

/// What a read kept, as Node's `HolidayCalendarRefresher.getContentDigest` hashes it: each
/// holiday's `startsOn|endsOn|name` on a line of its own, in order, SHA-256 in hex. A server of
/// an older version beside this one goes by it.
fn content_digest(holidays: &[StoredHoliday]) -> String {
    let mut hash = Sha256::new();
    for (starts_on, ends_on, name) in holidays {
        hash.update(format!("{starts_on}|{ends_on}|{name}\n").as_bytes());
    }
    hex::encode(hash.finalize())
}

/// Gives a calendar `holidays` as those of its link, in place of the ones it has from there; those
/// typed in stay. Whether that changed any.
async fn replace_link_holidays(
    tx: &mut Transaction<'static, Postgres>,
    calendar_id: Uuid,
    holidays: &[StoredHoliday],
) -> Result<bool, sqlx::Error> {
    let mut stored: Vec<StoredHoliday> = sqlx::query_as(
        r#"SELECT "startsOn", "endsOn", "name" FROM "Holiday"
           WHERE "holidayCalendarId" = $1 AND "isFromCalendarLink" = TRUE AND "deletedAt" IS NULL"#,
    )
    .bind(calendar_id)
    .fetch_all(&mut **tx)
    .await?;
    stored.sort();
    if stored == holidays {
        return Ok(false);
    }
    sqlx::query(
        r#"DELETE FROM "Holiday" WHERE "holidayCalendarId" = $1 AND "isFromCalendarLink" = TRUE"#,
    )
    .bind(calendar_id)
    .execute(&mut **tx)
    .await?;
    let starts: Vec<&str> = holidays.iter().map(|holiday| holiday.0.as_str()).collect();
    let ends: Vec<&str> = holidays.iter().map(|holiday| holiday.1.as_str()).collect();
    let names: Vec<&str> = holidays.iter().map(|holiday| holiday.2.as_str()).collect();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Holiday" ("_id", "projectId", "holidayCalendarId", "name", "startsOn",
               "endsOn", "isFromCalendarLink", "version", "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), c."projectId", c."_id", x.name, x.starts, x.ends, TRUE, 1,
               '{SYSTEM_ACTOR}', now(), now()
           FROM "HolidayCalendar" c, unnest($2::text[], $3::text[], $4::text[]) AS x(starts, ends, name)
           WHERE c."_id" = $1"#
    )))
    .bind(calendar_id)
    .bind(starts)
    .bind(ends)
    .bind(names)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

impl PgOnCallStore {
    /// A calendar's link as it was written.
    fn link_of(&self, stored: Option<String>) -> Option<String> {
        super::super::decrypted(
            stored,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
    }

    fn calendar_of(&self, row: Value) -> Result<HolidayCalendarRecord, DomainError> {
        let row: CalendarRow = decode(row)?;
        Ok(HolidayCalendarRecord {
            id: row.id,
            project_id: row.project_id,
            name: row.name,
            calendar_url: self.link_of(row.calendar_url),
            calendar_host: row.calendar_host,
            holidays: row.holidays.into_iter().filter_map(holiday_of).collect(),
            last_read_at: row.last_read_at,
            last_read_attempt_at: row.last_read_attempt_at,
            last_read_error: row.last_read_error,
            last_read_http_status: row.last_read_http_status,
            next_read_at: row.next_read_at,
        })
    }

    pub(super) async fn get_holiday_calendar_impl(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        let Some(id) = uuid_of(calendar_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {CALENDAR_ROW} FROM "HolidayCalendar" c
               WHERE c."_id" = $1 AND c."deletedAt" IS NULL"#
        );
        let row = self.one(&sql, id).await?;
        row.map(|row| self.calendar_of(row)).transpose()
    }

    pub(super) async fn list_holiday_calendars_by_ids_impl(
        &self,
        calendar_ids: &[String],
    ) -> Result<Vec<HolidayCalendarRecord>, DomainError> {
        let mut ids: Vec<Uuid> = calendar_ids.iter().filter_map(|id| uuid_of(id)).collect();
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            r#"SELECT {CALENDAR_ROW} FROM "HolidayCalendar" c
               WHERE c."_id" = ANY($1) AND c."deletedAt" IS NULL"#
        );
        self.count_read_query();
        let rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&ids)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.into_iter().map(|row| self.calendar_of(row)).collect()
    }

    /// Writes the calendar, its link encrypted, and its holidays as days: those it no
    /// longer has are deleted; each new one is the link's when the calendar has a link.
    pub(super) async fn upsert_holiday_calendar_impl(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&calendar.id)?;
        let project_id = id_to_write(&calendar.project_id)?;
        let url = calendar
            .calendar_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .map(|url| ou_crypto::encrypt(url, &self.encryption_secret));
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "calendarUrl", "calendarHost",
                   "lastReadAt", "lastReadAttemptAt", "lastReadError", "lastReadHttpStatus",
                   "nextReadAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "calendarUrl" = EXCLUDED."calendarUrl", "calendarHost" = EXCLUDED."calendarHost",
                   "lastReadAt" = EXCLUDED."lastReadAt", "lastReadAttemptAt" = EXCLUDED."lastReadAttemptAt",
                   "lastReadError" = EXCLUDED."lastReadError",
                   "lastReadHttpStatus" = EXCLUDED."lastReadHttpStatus",
                   "nextReadAt" = EXCLUDED."nextReadAt",
                   "version" = "HolidayCalendar"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&calendar.name, 100))
        .bind(url)
        .bind(&calendar.calendar_host)
        .bind(calendar.last_read_at)
        .bind(calendar.last_read_attempt_at)
        .bind(calendar.last_read_error.as_deref().map(|e| fit(e, 500)))
        .bind(calendar.last_read_http_status.map(i32::from))
        .bind(calendar.next_read_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let days: Vec<(String, String, String)> = calendar
            .holidays
            .iter()
            .map(|holiday| {
                let (starts, ends) = holiday_days(holiday);
                (holiday.name.clone().unwrap_or_default(), starts, ends)
            })
            .collect();
        let names: Vec<String> = days.iter().map(|d| d.0.clone()).collect();
        let starts: Vec<String> = days.iter().map(|d| d.1.clone()).collect();
        let ends: Vec<String> = days.iter().map(|d| d.2.clone()).collect();
        sqlx::query(
            r#"DELETE FROM "Holiday" h
               WHERE h."holidayCalendarId" = $1
                 AND h."isFromCalendarLink" = TRUE
                 AND NOT EXISTS (
                   SELECT 1 FROM unnest($2::text[], $3::text[], $4::text[]) AS x(name, starts, ends)
                   WHERE x.name = h."name" AND x.starts = h."startsOn" AND x.ends = h."endsOn")"#,
        )
        .bind(id)
        .bind(&names)
        .bind(&starts)
        .bind(&ends)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Holiday" ("_id", "projectId", "holidayCalendarId", "name", "startsOn",
                   "endsOn", "isFromCalendarLink", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT gen_random_uuid(), $2, $1, x.name, x.starts, x.ends, $5, 1, '{SYSTEM_ACTOR}', now(), now()
               FROM unnest($3::text[], $4::text[], $6::text[]) AS x(name, starts, ends)
               WHERE NOT EXISTS (SELECT 1 FROM "Holiday" h WHERE h."holidayCalendarId" = $1
                   AND h."name" = x.name AND h."startsOn" = x.starts AND h."endsOn" = x.ends
                   AND h."deletedAt" IS NULL)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(&names)
        .bind(&starts)
        .bind(calendar.calendar_url.as_deref().is_some_and(|url| !url.is_empty()))
        .bind(&ends)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        self.bump_epoch();
        Ok(())
    }

    pub(super) async fn claim_holiday_calendar_impl(
        &self,
        calendar_id: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        let Some(id) = uuid_of(calendar_id) else {
            return Ok(None);
        };
        let row: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "HolidayCalendar" c SET "lastReadAttemptAt" = $2, "nextReadAt" = $3
               WHERE c."_id" = $1 AND c."deletedAt" IS NULL
                 AND (c."lastReadAttemptAt" IS NULL OR c."lastReadAttemptAt" <= $4)
               RETURNING {CALENDAR_ROW}"#
        )))
        .bind(id)
        .bind(at)
        .bind(at + HOLIDAY_CALENDAR_READ_LEASE)
        .bind(at - HOLIDAY_CALENDAR_READ_COOLDOWN)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(|row| self.calendar_of(row)).transpose()
    }

    /// Claims one of the calendars whose link is due `at`: a link nobody tried yet first, then the
    /// one that was tried longest ago. `None` where none is due.
    pub(crate) async fn claim_due_holiday_calendar(
        &self,
        at: DateTime<Utc>,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        let row: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "HolidayCalendar" c SET "lastReadAttemptAt" = $1, "nextReadAt" = $2
               WHERE c."_id" = (
                   SELECT "_id" FROM "HolidayCalendar"
                   WHERE "deletedAt" IS NULL
                     AND "calendarUrl" IS NOT NULL
                     AND BTRIM("calendarUrl") <> ''
                     AND ("nextReadAt" IS NULL OR "nextReadAt" <= $1)
                   ORDER BY "lastReadAttemptAt" ASC NULLS FIRST, "_id"
                   LIMIT 1
                   FOR NO KEY UPDATE SKIP LOCKED)
               RETURNING {CALENDAR_ROW}"#
        )))
        .bind(at)
        .bind(at + HOLIDAY_CALENDAR_READ_LEASE)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(|row| self.calendar_of(row)).transpose()
    }

    /// Keeps a read in one transaction, so that nobody finds half of it, and that no holiday changes
    /// without the schedules that are off on the calendar being told.
    pub(super) async fn keep_holiday_calendar_read_impl(
        &self,
        calendar: &HolidayCalendarRecord,
        read: &HolidayCalendarRead,
    ) -> Result<bool, DomainError> {
        let id = id_to_write(&calendar.id)?;
        let mut tx = self.begin().await?;
        // Not `FOR UPDATE`: a schedule whose layer is off on the calendar can be saved meanwhile.
        let stored: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "calendarUrl" FROM "HolidayCalendar"
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "lastReadAttemptAt" = $2
               FOR NO KEY UPDATE"#,
        )
        .bind(id)
        .bind(calendar.last_read_attempt_at)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let link = self.link_of(stored.flatten());
        if link.is_none() || link != calendar.calendar_url {
            return Ok(false);
        }
        let kept = match &read.outcome {
            Ok(holidays) => {
                let holidays = in_order(holidays);
                let are_new = replace_link_holidays(&mut tx, id, &holidays).await;
                if are_new.map_err(failed)? {
                    mark_schedules_off_on_holiday_calendars(&mut *tx, &[id])
                        .await
                        .map_err(failed)?;
                }
                sqlx::query(
                    r#"UPDATE "HolidayCalendar"
                       SET "lastReadAt" = $2, "lastReadError" = NULL, "lastReadHttpStatus" = NULL,
                           "contentDigest" = $3, "nextReadAt" = $4,
                           "updatedAt" = now(), "version" = "version" + 1
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(read.at)
                .bind(content_digest(&holidays))
            }
            Err(failure) => sqlx::query(
                r#"UPDATE "HolidayCalendar"
                   SET "lastReadError" = $2, "lastReadHttpStatus" = $3, "nextReadAt" = $4,
                       "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(failure.error.as_str())
            .bind(failure.http_status.map(i32::from)),
        };
        kept.bind(read.next_read_at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(true)
    }
}
