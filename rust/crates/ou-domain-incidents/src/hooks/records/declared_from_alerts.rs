//! What an incident declared from alerts does with them once it is made
//! (`IncidentService.linkAlertsDeclaredWithIncident`, `IncidentAlertService`): its feed names
//! them, each is linked to it, and their owners own it too. They are acknowledged behind the
//! request, as the declaration asked ([`DeclaredAlerts`]).
//!
//! The incident is saved by then, and the rest of what a new one gets comes after this, its
//! pages too. So an alert or an owner that fails is logged and left to the incident's follow-up
//! job, and everything else goes on. In a create that goes on, what follows from a link that was
//! written before is done as well.

use super::*;
use crate::on_their_way;
use crate::rules::{tell_rule_executed, RULE_WAITED_KEY};
use futures::StreamExt;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::PgService;
use ou_workers::consumers::record_created_follow_up::DECLARED_ALERTS_FOLLOW_UP_JOB;
use std::time::Duration;

/// How many alerts are acknowledged at the same time.
const ACKNOWLEDGED_AT_ONCE: usize = 5;

/// How long the server that declared an incident has to say that it is still at its alerts, before
/// their job goes on with them.
const HELD_FOR: Duration = Duration::from_secs(30);

pub(super) async fn apply_carried_incident_alerts(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    feeds: &RecordFeeds,
    created: &PgRow,
    on_create: &OnCreate,
    alerts: &CarriedIncidentAlerts,
) {
    let caller_props = &on_create.create_by.props;
    let left = &on_create.steps_left;
    let (project_id, incident_id) = (id_of(created, "projectId"), id_of(created, "_id"));
    let record = WorkspaceRecord::new(&project_id, WorkspaceEventType::Incident, &incident_id);
    // The creator that OneUptime's own engine names, or the caller (`getDeclaringUserId`).
    let declared_by = if caller_props.is_root {
        id_of(created, "createdByUserId")
    } else {
        caller_props.user_id.clone().unwrap_or_default()
    };
    // The alerts are told of once, in one "Declared from N alerts" entry, rather than once for
    // each link: declaring the incident from them is what made it, so the entry is the first
    // line of its feed.
    let rule_id = id_of(created, "alertIncidentRuleId");
    let written = lifecycle::write_declared_from_alerts(
        ctx.service,
        feeds,
        &record,
        &alerts.alert_ids_to_link,
        (Some(declared_by.as_str()), caller_props),
        (
            alerts.declared_by_rule_name.as_deref(),
            Some(rule_id.as_str()).filter(|id| !id.is_empty()),
        ),
        created.get("createdAt").and_then(moment_of),
    )
    .await;
    left.or_left(
        written,
        (),
        "Writing which alerts an incident was declared from failed",
    );

    let incident = DeclaredIncident {
        ctx,
        project_id: &project_id,
        incident_id: &incident_id,
        declared_by: &declared_by,
        is_resumed: on_create.resumed.is_some(),
        left,
    };
    let mut failures = Vec::new();
    for alert_id in &alerts.alert_ids_to_link {
        if let Err(error) = incident.link(alert_id).await {
            failures.push((alert_id, error));
        }
    }
    incident.log(&failures, alerts.alert_ids_to_link.len());
    // Only OneUptime's own engine says that a rule declares the incident.
    let rule_waited = on_create.create_by.misc_data_props.get(RULE_WAITED_KEY);
    let rule_waited = rule_waited
        .filter(|_| caller_props.is_root)
        .and_then(Value::as_i64)
        .and_then(|minutes| i32::try_from(minutes).ok());
    if let Some(waited) = rule_waited {
        let rule = alerts.declared_by_rule_name.as_deref().unwrap_or_default();
        let (rule, named, link) = ((rule, waited), name_of(created), feeds.link(&record));
        for alert_id in &alerts.alert_ids_to_link {
            let alert = (project_id.as_str(), alert_id.as_str());
            tell_rule_executed(ctx.service, alert, rule, (&named, &link), true).await;
        }
    }
    if alerts.carry_over_alert_owners {
        if let Err(error) = incident.take_owners_of(&alerts.alert_ids_to_link).await {
            tracing::error!(
                %project_id,
                %incident_id,
                error = %error,
                "Adding the owners of the alerts an incident was declared from failed"
            );
            left.leave_unless_refused(&error);
        }
    }
    let Some(pool) = pool else {
        return;
    };
    // Where the incident is acknowledged or resolved by now, it may take along those that nobody
    // asked to acknowledge, too.
    let moves_some = !alerts.alert_ids_to_acknowledge.is_empty()
        || (lifecycle::takes_alerts_along(pool, &record).await).unwrap_or(true);
    if moves_some {
        let declared = DeclaredAlerts {
            project_id,
            incident_id,
            declared_by,
            alerts: alerts.clone(),
        };
        declared.start(ctx, pool, left).await;
    }
}

/// An incident by its number: "Incident INC-7".
fn name_of(incident: &PgRow) -> String {
    let prefixed = incident
        .get("incidentNumberWithPrefix")
        .and_then(Value::as_str)
        .filter(|number| !number.is_empty())
        .map(str::to_string);
    let number = prefixed.unwrap_or_else(|| {
        let number = incident.get("incidentNumber").and_then(Value::as_i64);
        format!("#{}", number.map(|n| n.to_string()).unwrap_or_default())
    });
    format!("Incident {number}")
}

struct DeclaredIncident<'a> {
    ctx: HookContext<'a>,
    project_id: &'a str,
    incident_id: &'a str,
    /// Whoever declared it; empty for an API key, a workflow or a rule.
    declared_by: &'a str,
    /// Whether its create ended before all of this was done, and goes on now.
    is_resumed: bool,
    /// Whether some of this is left to its follow-up job.
    left: &'a StepsLeft,
}

impl DeclaredIncident<'_> {
    /// The alerts that could not be linked, of how many.
    fn log(&self, failures: &[(&String, DbError)], alerts: usize) {
        let (project_id, incident_id) = (self.project_id, self.incident_id);
        for (alert_id, error) in failures {
            tracing::error!(
                project_id,
                incident_id,
                error = %error,
                "Alert {alert_id} could not be linked to the incident declared from it"
            );
            self.left.leave_unless_refused(error);
        }
        if !failures.is_empty() {
            tracing::error!(
                project_id,
                incident_id,
                "{} of {alerts} alerts could not be linked to the incident declared from them",
                failures.len()
            );
        }
    }

    async fn link(&self, alert_id: &str) -> Result<(), DbError> {
        let link_table = table("IncidentAlert")?;
        let root = InteractionProps::root();
        let mut link = object([
            ("projectId", json!(self.project_id)),
            ("incidentId", json!(self.incident_id)),
            ("alertId", json!(alert_id)),
        ]);
        let service = self.ctx.service;
        let written = find_rows(
            self.ctx,
            "IncidentAlert",
            link.clone(),
            columns(&["_id"]),
            None,
            1,
        )
        .await?;
        let written = written
            .first()
            .and_then(|link| Uuid::parse_str(&id_of(link, "_id")).ok());
        if written.is_some() && !self.is_resumed {
            return Ok(());
        }
        if !self.declared_by.is_empty() {
            link.insert("createdByUserId".to_string(), json!(self.declared_by));
        }
        let mut create = CreateBy::new(link, root);
        create.misc_data_props.insert(
            lifecycle::DECLARED_WITH_INCIDENT_KEY.to_string(),
            json!(true),
        );
        match written {
            Some(link_id) => service
                .go_on_with_create(link_table, link_id, create, Value::Null)
                .await
                .map(drop),
            None => match service.create_with(link_table, create).await {
                // Somebody linked it in the meantime.
                Ok(_) | Err(DbError::ValueTaken { .. }) => Ok(()),
                Err(error) => Err(error),
            },
        }
    }

    /// The alerts' owners own the incident too (`copyAlertOwnersToIncident`), told of it by its
    /// "Incident Created" notification.
    async fn take_owners_of(&self, alert_ids: &[String]) -> Result<(), DbError> {
        let mut owners = Map::new();
        for (owner_table, owner_column, picked) in [
            ("AlertOwnerTeam", "teamId", "ownerTeams"),
            ("AlertOwnerUser", "userId", "ownerUsers"),
        ] {
            let query = object([
                ("projectId", json!(self.project_id)),
                (
                    "alertId",
                    json!({ "_type": "Includes", "value": alert_ids }),
                ),
            ]);
            let rows = read(self.ctx, owner_table, query, &[owner_column], None).await?;
            let ids: Vec<String> = rows.iter().map(|row| id_of(row, owner_column)).collect();
            owners.insert(picked.to_string(), json!(ids));
        }
        add_owners(
            self.ctx,
            INCIDENT.owner_picks(),
            self.incident_id,
            self.project_id,
            &owners,
            &InteractionProps::root(),
            Some(true),
        )
        .await
    }
}

/// The alerts an incident was declared from, once they are linked to it: each goes where the
/// incident takes it, as the switches of their project say, and is acknowledged where the
/// declaration asked for that.
///
/// It is done behind the request: neither its answer nor anything else a new incident gets waits for
/// it. The server that declared the incident begins at once, and holds back the job that it queued
/// before. Where an alert is left, or the server stops, the job does the rest.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeclaredAlerts {
    project_id: String,
    incident_id: String,
    /// Whoever declared it; empty for an API key, a workflow or a rule.
    declared_by: String,
    alerts: CarriedIncidentAlerts,
}

impl DeclaredAlerts {
    fn job(&self) -> JobWithRecord {
        let key = format!("declared-alerts-follow-up:{}", self.incident_id);
        JobWithRecord {
            held_for: HELD_FOR,
            ..feeds::follow_up_job(DECLARED_ALERTS_FOLLOW_UP_JOB, json!(self), key)
        }
    }

    /// Begins with them behind whoever declared the incident. Where their job cannot be queued,
    /// they are `left` to the incident's own.
    async fn start(self, ctx: HookContext<'_>, pool: &PgPool, left: &StepsLeft) {
        let job = self.job();
        left.or_left(
            feeds::try_enqueue_follow_up_job(pool, &job).await,
            (),
            "The job of the alerts an incident was declared from could not be queued",
        );
        let (service, table, pool) = (ctx.service.clone(), ctx.table, pool.clone());
        on_their_way::start(async move {
            let ctx = HookContext {
                service: &service,
                table,
            };
            let kept = record_follow_up::keep_job(&pool, &job);
            let are_done = self.bring_along(ctx, &pool).await;
            drop(kept);
            let settled = if are_done {
                job.take_back(&pool).await
            } else {
                job.let_go(&pool).await
            };
            if let Err(error) = settled {
                tracing::warn!(
                    job = %job.idempotency_key,
                    %error,
                    "The job of the alerts an incident was declared from could not be reached: it runs by itself"
                );
            }
        });
    }

    /// Goes on with them by their job, which is tried again after an error.
    pub(crate) async fn go_on(&self, service: &PgService, pool: &PgPool) -> Result<(), String> {
        let table = table("Incident").map_err(|error| error.to_string())?;
        if self.bring_along(HookContext { service, table }, pool).await {
            return Ok(());
        }
        Err(format!(
            "not all alerts that incident {} was declared from could be moved",
            self.incident_id
        ))
    }

    /// Brings them along, [`ACKNOWLEDGED_AT_ONCE`] at the same time: whether none is left for
    /// another try. One that cannot be moved, or that somebody else is changing, keeps no other
    /// waiting.
    async fn bring_along(&self, ctx: HookContext<'_>, pool: &PgPool) -> bool {
        let left = StepsLeft::default();
        let failed = |alert_id: Option<Uuid>, error: DbError| {
            left.leave_unless_refused(&error);
            tracing::error!(
                project_id = %self.project_id,
                incident_id = %self.incident_id,
                alert_id = alert_id.map(tracing::field::display),
                error = %error,
                "An alert could not be moved for the incident declared from it"
            );
        };
        let reading = async {
            let cause = self.cause(ctx).await?;
            let states = project_states(ctx, &ALERT, &self.project_id).await?;
            Ok::<_, DbError>((cause, states))
        };
        let (cause, states) = match reading.await {
            Ok((Some(cause), states)) => (cause, states),
            Ok((None, _)) => return true,
            Err(error) => {
                failed(None, error);
                return !left.are_any();
            }
        };
        let alert_ids = self.alerts.alert_ids_to_link.iter();
        let alert_ids: Vec<Uuid> = alert_ids
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        futures::stream::iter(alert_ids)
            .for_each_concurrent(ACKNOWLEDGED_AT_ONCE, |alert_id| {
                let bringing = self.bring(ctx, pool, alert_id, (&states, &cause));
                async move {
                    if let Err(error) = bringing.await {
                        failed(Some(alert_id), error);
                    }
                }
            })
            .await;
        !left.are_any()
    }

    /// Why the alerts are acknowledged, as the incident is now: everybody who sees an alert reads
    /// it, so a private incident is not named. None once the incident is gone.
    async fn cause(&self, ctx: HookContext<'_>) -> Result<Option<String>, DbError> {
        let incident = object([
            ("_id", json!(self.incident_id)),
            ("projectId", json!(self.project_id)),
        ]);
        let select = ["incidentNumber", "incidentNumberWithPrefix", "isPrivate"];
        let found = read(ctx, "Incident", incident, &select, None).await?;
        Ok(found.first().map(|incident| {
            if incident.get("isPrivate") == Some(&json!(true)) {
                "Acknowledged because a private incident was declared from this alert.".to_string()
            } else {
                let named = name_of(incident);
                format!("Acknowledged because {named} was declared from this alert.")
            }
        }))
    }

    /// Has an alert go where the incident takes it, and acknowledges it where the declaration asked
    /// for that.
    async fn bring(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        alert_id: Uuid,
        (states, cause): (&[StateDefinition], &str),
    ) -> Result<(), DbError> {
        let (project_id, incident_id) = (self.project_id.as_str(), self.incident_id.as_str());
        let incident = WorkspaceRecord::new(project_id, WorkspaceEventType::Incident, incident_id);
        let followed = lifecycle::follow_as_linked(ctx, pool, &incident, alert_id).await;

        let alerts = &self.alerts;
        let is_asked_for = alerts
            .alert_ids_to_acknowledge
            .contains(&alert_id.to_string());
        let state_id = alerts.acknowledged_alert_state_id.as_deref();
        let Some(state_id) = state_id.filter(|_| is_asked_for) else {
            return followed;
        };
        let acknowledged = self.acknowledge(ctx, alert_id, state_id, (states, cause));
        acknowledged.await.and(followed)
    }

    /// Acknowledges an alert, unless its incident took it along, or somebody else did it.
    async fn acknowledge(
        &self,
        ctx: HookContext<'_>,
        alert_id: Uuid,
        state_id: &str,
        (states, cause): (&[StateDefinition], &str),
    ) -> Result<(), DbError> {
        if self.is_acknowledged(ctx, alert_id, states).await? {
            return Ok(());
        }
        let mut acknowledged = object([
            ("projectId", json!(self.project_id)),
            ("alertId", json!(alert_id)),
            ("alertStateId", json!(state_id)),
            ("startsAt", json!(now_text())),
            ("rootCause", json!(cause)),
        ]);
        if !self.declared_by.is_empty() {
            acknowledged.insert("createdByUserId".to_string(), json!(self.declared_by));
        }
        let create = CreateBy::new(acknowledged, InteractionProps::root());
        let timelines = table("AlertStateTimeline")?;
        let Err(error) = ctx.service.create_with(timelines, create).await else {
            return Ok(());
        };
        // Somebody else may have acknowledged it in the meantime.
        if self.is_acknowledged(ctx, alert_id, states).await? {
            return Ok(());
        }
        Err(error)
    }

    /// Whether an alert is acknowledged by now, or resolved.
    async fn is_acknowledged(
        &self,
        ctx: HookContext<'_>,
        alert_id: Uuid,
        states: &[StateDefinition],
    ) -> Result<bool, DbError> {
        let alert = object([
            ("_id", json!(alert_id)),
            ("projectId", json!(self.project_id)),
        ]);
        let found = read(ctx, "Alert", alert, &["currentAlertStateId"], None).await?;
        let Some(alert) = found.first() else {
            return refuse("The alert could not be found in this project.");
        };
        let state_id = id_of(alert, "currentAlertStateId");
        Ok(is_acknowledged_among(states, &state_id))
    }
}
