//! What a page is about: the incident or the alert it names, as whoever asks reads it, or the
//! alert that something new becomes (`resolveRecord`).

use std::collections::HashMap;

use ou_db_pg::hooks::CreateBy;
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::record_privacy::{self, private_record_write_reason};
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PgRow};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_notifications::on_call_pages::{
    PageAbout, PageError, PageRecord, PageRecordKind, PageRequest,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::targets::NamedTarget;
use super::{
    could_not_be_sent, id_of, nobody_was_paged, refused, select_of, table, text, workflow_name,
    OnCallPager, ALERT_CREATED, INCIDENT_CREATED, RUNS,
};
use crate::escalation::DirectPageAbout;

/// Its table, which is also what a label calls it.
const fn table_of(kind: PageRecordKind) -> &'static str {
    match kind {
        PageRecordKind::Incident => "Incident",
        PageRecordKind::Alert => "Alert",
    }
}

/// What a run about it pages people with.
pub(super) const fn event_type_of(kind: PageRecordKind) -> &'static str {
    match kind {
        PageRecordKind::Incident => INCIDENT_CREATED,
        PageRecordKind::Alert => ALERT_CREATED,
    }
}

/// The column of a run that names one.
const fn run_column_of(kind: PageRecordKind) -> &'static str {
    match kind {
        PageRecordKind::Incident => "triggeredByIncidentId",
        PageRecordKind::Alert => "triggeredByAlertId",
    }
}

/// The columns of its number, as the project writes it and as it is.
const fn number_columns_of(kind: PageRecordKind) -> [&'static str; 2] {
    match kind {
        PageRecordKind::Incident => ["incidentNumberWithPrefix", "incidentNumber"],
        PageRecordKind::Alert => ["alertNumberWithPrefix", "alertNumber"],
    }
}

/// The columns [`Record::of_row`] reads.
fn select_for(kind: PageRecordKind) -> Map<String, Value> {
    let [prefixed, number] = number_columns_of(kind);
    select_of(&["_id", "title", prefixed, number])
}

/// The incident or the alert a page is about (`OnCallPageRecord`).
#[derive(Debug)]
pub(super) struct Record {
    kind: PageRecordKind,
    id: Uuid,
    /// "Incident INC-8", "Alert #12".
    pub(super) label: String,
    pub(super) title: String,
    /// The page created it: it is about something new.
    pub(super) is_new: bool,
}

impl Record {
    fn of_row(kind: PageRecordKind, row: &PgRow, is_new: bool) -> Option<Self> {
        let [prefixed, number] = number_columns_of(kind);
        let number = match text(row, prefixed) {
            Some(prefixed) => prefixed,
            None => format!(
                "#{}",
                row.get(number)
                    .filter(|number| !number.is_null())
                    .map(|number| number.as_str().map_or(number.to_string(), str::to_string))
                    .unwrap_or_default()
            ),
        };
        Some(Self {
            kind,
            id: id_of(row)?,
            label: format!("{} {number}", table_of(kind)),
            title: text(row, "title").unwrap_or_default(),
            is_new,
        })
    }

    pub(super) fn about(&self) -> DirectPageAbout {
        let id = self.id.to_string();
        match self.kind {
            PageRecordKind::Incident => DirectPageAbout::Incident { id },
            PageRecordKind::Alert => DirectPageAbout::Alert { id },
        }
    }

    pub(super) fn named(&self) -> PageRecord {
        PageRecord {
            kind: self.kind,
            id: self.id,
            label: self.label.clone(),
        }
    }
}

impl OnCallPager {
    /// The record the page is about. A new alert carries the `policies` the page names.
    pub(super) async fn resolve_record(
        &self,
        request: &PageRequest,
        policies: &[NamedTarget],
    ) -> Result<Record, PageError> {
        let (kind, id) = match &request.about {
            PageAbout::Record { kind, id, .. } => (*kind, *id),
            PageAbout::NewAlert { .. } => return self.create_alert(request, policies).await,
        };
        let row = self
            .service
            .find_one_by_id(
                table(table_of(kind))?,
                id,
                Some(&select_for(kind)),
                &request.props,
            )
            .await
            .map_err(refused)?;
        let record = row
            .and_then(|row| Record::of_row(kind, &row, false))
            .ok_or_else(|| nobody_was_paged(&format!("No {} has the ID {id}.", kind.noun())))?;
        self.assert_may_page_about(&record, &request.props).await?;
        Ok(record)
    }

    /// A private incident or alert is paged about only through the teams that own it, by a person
    /// named its owner, and by who acts on every private record, as every change of one is
    /// (`assertMayPageAbout`).
    async fn assert_may_page_about(
        &self,
        record: &Record,
        props: &InteractionProps,
    ) -> Result<(), PageError> {
        let kind = match record.kind {
            PageRecordKind::Incident => record_privacy::INCIDENT,
            PageRecordKind::Alert => record_privacy::ALERT,
        };
        let is_reached = self
            .service
            .private_record_reached(
                table(RUNS)?,
                DatabaseRequestType::Create,
                record.id,
                kind,
                props,
            )
            .await
            .map_err(refused)?;
        if is_reached {
            return Ok(());
        }
        Err(PageError::NotAllowed(format!(
            "You do not have permission to page anyone about this {}. {}",
            kind.noun,
            private_record_write_reason(kind.noun)
        )))
    }

    /// The severity of the alert something new becomes: the one the page names, when it is the
    /// project's, else the project's most severe that is not archived.
    async fn alert_severity(&self, project: Uuid, named: Option<Uuid>) -> Result<Uuid, PageError> {
        let found: Option<Uuid> = match named {
            Some(named) => {
                sqlx::query_scalar(
                    r#"SELECT "_id" FROM "AlertSeverity"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(named)
                .bind(project)
                .fetch_optional(&self.pool)
                .await
            }
            None => {
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "_id" FROM "AlertSeverity"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                       ORDER BY {} LIMIT 1"#,
                    in_list_order("AlertSeverity")
                )))
                .bind(project)
                .fetch_optional(&self.pool)
                .await
            }
        }
        .map_err(|error| could_not_be_sent(&error))?;
        found.ok_or_else(|| {
            nobody_was_paged(&match named {
                Some(named) => format!("No alert severity has the ID {named}."),
                None => "This project has no alert severities, and a page about something new is an alert. Add one in Project Settings.".to_string(),
            })
        })
    }

    /// The alert a page about something new becomes, created as whoever asks, with the policies
    /// the page names, which it starts as it starts its own (`createAlert`).
    async fn create_alert(
        &self,
        request: &PageRequest,
        policies: &[NamedTarget],
    ) -> Result<Record, PageError> {
        let PageAbout::NewAlert {
            title,
            description,
            severity_id,
            root_cause,
        } = &request.about
        else {
            return Err(could_not_be_sent(&"it is not about something new"));
        };
        let severity = self
            .alert_severity(request.project_id, *severity_id)
            .await?;
        let mut alert = Map::from_iter([
            ("projectId".to_string(), json!(request.project_id)),
            ("title".to_string(), json!(title.trim())),
            ("alertSeverityId".to_string(), json!(severity)),
        ]);
        let written = |text: &Option<String>| {
            let text = text.as_deref().map(str::trim)?;
            (!text.is_empty()).then(|| text.to_string())
        };
        if let Some(description) = written(description) {
            alert.insert("description".to_string(), json!(description));
        }
        if !policies.is_empty() {
            let policies: Vec<Value> = policies.iter().map(|p| json!({ "_id": p.id })).collect();
            alert.insert("onCallDutyPolicies".to_string(), json!(policies));
        }
        // Where the alert came from, for whoever opens it.
        let root_cause = written(root_cause).or_else(|| {
            let name = workflow_name(&request.props)?;
            let said = FeedMarkdown::template(
                &["Created by workflow **", "** to page people."],
                &[MarkdownArg::Text(&name)],
            );
            Some(said.into_string())
        });
        if let Some(root_cause) = root_cause {
            alert.insert("rootCause".to_string(), json!(root_cause));
        }
        let alerts = table(table_of(PageRecordKind::Alert))?;
        let created = self
            .service
            .create(alerts, alert, &request.props, Vec::new())
            .await
            .map_err(refused)?;
        let id =
            id_of(&created.record).ok_or_else(|| could_not_be_sent(&"the new alert has no id"))?;
        // Read back as OneUptime: whoever may create an alert, and not read one, is still told
        // which was created.
        self.service
            .find_one_by_id(
                alerts,
                id,
                Some(&select_for(PageRecordKind::Alert)),
                &InteractionProps::root(),
            )
            .await
            .map_err(refused)?
            .and_then(|row| Record::of_row(PageRecordKind::Alert, &row, true))
            .ok_or_else(|| could_not_be_sent(&"the new alert could not be read"))
    }

    /// Starts a policy for a record that is there already, as whoever asks (`startPolicy`): the
    /// run of it the Dashboard's Execute On-Call Policy creates, which its hooks schedule. Which
    /// workflow started it and what the person who paged wrote are OneUptime's to write, and no
    /// caller's. The run, when its id is known.
    pub(super) async fn start_policy(
        &self,
        request: &PageRequest,
        policy: Uuid,
        record: &Record,
        message: Option<&str>,
    ) -> Result<Option<Uuid>, DbError> {
        let mut run = Map::from_iter([
            ("projectId".to_string(), json!(request.project_id)),
            ("onCallDutyPolicyId".to_string(), json!(policy)),
            (run_column_of(record.kind).to_string(), json!(record.id)),
            (
                "userNotificationEventType".to_string(),
                json!(event_type_of(record.kind)),
            ),
        ]);
        if request.as_observers {
            run.insert("isObserverPage".to_string(), json!(true));
        }
        let mut create_by = CreateBy::new(run, request.props.clone());
        create_by.server_set_columns = [
            ("triggeredByWorkflowId", request.props.workflow_id.clone()),
            ("triggeredByWorkflowName", workflow_name(&request.props)),
            ("pageMessage", message.map(str::to_string)),
        ]
        .into_iter()
        .filter_map(|(column, value)| Some((column.to_string(), json!(value?))))
        .collect();
        let runs = ou_db_pg::find_table(RUNS)
            .ok_or_else(|| DbError::Database(format!("{RUNS} is not known.")))?;
        let created = self.service.create_with(runs, create_by).await?;
        Ok(id_of(&created.record))
    }

    /// The runs a new alert started as it was created, by their policy.
    pub(super) async fn runs_of_new(&self, record: &Record) -> HashMap<Uuid, Uuid> {
        let runs: Result<Vec<(Uuid, Uuid)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "onCallDutyPolicyId", "_id" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByAlertId" = $1 AND "onCallDutyPolicyId" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(record.id)
        .fetch_all(&self.pool)
        .await;
        // The page went out all the same.
        runs.inspect_err(|error| tracing::warn!(%error, "Could not read which runs a page started"))
            .unwrap_or_default()
            .into_iter()
            .collect()
    }
}
