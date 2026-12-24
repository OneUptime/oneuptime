//! The incidents and alerts that emails opened, found by the fingerprint each carries of the email
//! that opened it, and the notes that replies leave on them (`IncomingEmailOpenForEveryEmail`).

use super::*;
use ou_model_hooks::told_to_others::ToldRecord;

/// The most records of a kind read for one email (`MAX_RECORDS_READ_FOR_AN_EMAIL`).
const RECORDS_READ: i64 = 100;

/// An incident or an alert that an email opened.
#[derive(Debug)]
pub(crate) struct EmailRecord {
    pub kind: RecordKind,
    pub id: Uuid,
    pub title: String,
    pub created_at: DateTime<Utc>,
    /// The fingerprint of the email that opened it.
    pub fingerprint: Option<String>,
    /// Whether it is in a state that is not resolved.
    pub is_open: bool,
}

/// The records read for an email.
#[derive(Debug, Clone, Copy)]
pub(crate) enum EmailRecords<'a> {
    /// Those that the emails with these fingerprints opened.
    OpenedBy(&'a [String]),
    /// Those with these ids.
    WithIds(&'a [Uuid]),
}

impl RecordKind {
    /// Whether the record `r` is the monitor `$1`'s.
    const fn is_of_monitor_sql(self) -> &'static str {
        match self {
            Self::Incident => {
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#
            }
            Self::Alert => r#"r."monitorId" = $1"#,
        }
    }
}

impl MonitorRecords {
    /// Names those of `found` that are private by their numbers in place of their titles: the
    /// monitor's log says what became of an email, and is read by people who may not open them.
    async fn name_private_by_number(
        &self,
        kind: RecordKind,
        found: &mut [EmailRecord],
    ) -> Result<(), RecordsError> {
        let ids: Vec<Uuid> = found.iter().map(|record| record.id).collect();
        let private = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "{noun}Number" AS "number", "{noun}NumberWithPrefix" AS "numberWithPrefix"
               FROM "{table}" WHERE "_id" = ANY($1) AND "isPrivate" = TRUE"#,
            noun = kind.noun(),
            table = kind.table(),
        )))
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        for row in &private {
            let id: Uuid = row.try_get("_id")?;
            let number: Option<i32> = row.try_get("number")?;
            let with_prefix = non_empty(row, "numberWithPrefix")?;
            let number = number.map(i64::from);
            let told = ToldRecord::numbered(kind.table(), with_prefix.as_deref(), number, true);
            for record in found.iter_mut().filter(|record| record.id == id) {
                record.title = told.instead_of_title().unwrap_or_default();
            }
        }
        Ok(())
    }

    /// The monitor's `records` of `kind`, open and resolved, the newest first.
    pub(crate) async fn email_records(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        monitor_id: Uuid,
        records: EmailRecords<'_>,
    ) -> Result<Vec<EmailRecord>, RecordsError> {
        let column = match records {
            EmailRecords::OpenedBy(_) => "seriesFingerprint",
            EmailRecords::WithIds(_) => "_id",
        };
        let sql = format!(
            r#"SELECT r."_id", r."title", r."createdAt", r."seriesFingerprint", r."{state}" AS "stateId"
               FROM "{table}" r
               WHERE {of_monitor} AND r."projectId" = $2 AND r."{column}" = ANY($3)
                 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" DESC LIMIT {RECORDS_READ}"#,
            state = kind.current_state_column(),
            table = kind.table(),
            of_monitor = kind.is_of_monitor_sql(),
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(monitor_id)
            .bind(project_id);
        let query = match records {
            EmailRecords::OpenedBy(fingerprints) => query.bind(fingerprints),
            EmailRecords::WithIds(ids) => query.bind(ids),
        };
        let rows = query.fetch_all(&self.pool).await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let states = self.project_states(kind, project_id).await?;
        let mut found = Vec::with_capacity(rows.len());
        for row in &rows {
            let state: Option<Uuid> = row.try_get("stateId")?;
            let state = state.map(|state| state.to_string());
            found.push(EmailRecord {
                kind,
                id: row.try_get("_id")?,
                title: non_empty(row, "title")?.unwrap_or_default(),
                created_at: row.try_get("createdAt")?,
                fingerprint: non_empty(row, "seriesFingerprint")?,
                is_open: state.is_some_and(|state| states.unresolved.contains(&state)),
            });
        }
        self.name_private_by_number(kind, &mut found).await?;
        Ok(found)
    }

    /// How many of the monitor's records of `kind` emails opened in the hour before `now`, with
    /// those that wait to be written.
    pub(crate) async fn opened_by_emails_in_the_hour(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<i64, RecordsError> {
        let opened: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" r
               WHERE {of_monitor} AND r."projectId" = $2 AND r."seriesFingerprint" LIKE 'email:%'
                 AND r."createdAt" >= $3 AND r."deletedAt" IS NULL"#,
            table = kind.table(),
            of_monitor = kind.is_of_monitor_sql(),
        )))
        .bind(monitor_id)
        .bind(project_id)
        .bind(now - ChronoDuration::hours(1))
        .fetch_one(&self.pool)
        .await?;
        let waiting = self.waiting_records(monitor_id).await?;
        let of_an_email = |record: &NewRecord| {
            let series = record.as_open().series_fingerprint;
            record.kind == kind && series.is_some_and(|series| series.starts_with("email:"))
        };
        let waiting = waiting.iter().filter(|one| of_an_email(&one.record));
        Ok(opened + i64::try_from(waiting.count()).unwrap_or(i64::MAX))
    }

    /// Adds a note, Markdown, to an incident or alert as a private note with this id, unless it
    /// was added already.
    pub(crate) async fn add_private_note(
        &self,
        project_id: Uuid,
        record: &EmailRecord,
        (id, note): (Uuid, &str),
        now: DateTime<Utc>,
    ) -> Result<(), RecordsError> {
        let table = match record.kind {
            RecordKind::Incident => "IncidentInternalNote",
            RecordKind::Alert => "AlertInternalNote",
        };
        let mut data = Map::new();
        data.insert("_id".to_string(), json!(id));
        data.insert("projectId".to_string(), json!(project_id));
        data.insert(
            record.kind.timeline_record_column().to_string(),
            json!(record.id),
        );
        data.insert("note".to_string(), json!(note));
        data.insert("postedAt".to_string(), json!(now.to_rfc3339()));
        match self.create(table, data, Map::new()).await {
            Err(error) if !is_written(&error) => Err(error.into()),
            _ => Ok(()),
        }
    }
}
