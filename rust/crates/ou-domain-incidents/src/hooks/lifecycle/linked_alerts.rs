//! An incident and the alerts linked to it stay in step, as three switches of their project say
//! (Node's `IncidentAlertService`): the alerts follow the incident when it is acknowledged or
//! resolved, and the incident is resolved with the last of its alerts.

use super::super::moved_together::{
    keep_incident, take_along, tell, write_linked_alerts_moved, LeadingIncident, TakenAlongBy,
    ALERTS,
};
use super::*;
use crate::on_their_way;
use futures::StreamExt;
use ou_markdown::{FeedMarkdown, MarkdownArg};

/// How many alerts of an incident move at the same time.
const MOVED_AT_ONCE: usize = 5;

/// Has the alerts linked to an incident follow it, behind whoever moved it. When its episode took
/// it along, they follow with the alerts of the episode's other incidents.
pub(crate) fn follow_incident(
    ctx: HookContext<'_>,
    pool: &PgPool,
    feeds: &RecordFeeds,
    incident: LeadingIncident,
) {
    if let Some(leading) = keep_incident(incident) {
        let by = leading.incident.clone();
        follow_incidents(ctx, pool, feeds, vec![leading], by);
    }
}

/// Has the alerts linked to `incidents` follow them, behind whoever moved them, and ends what each
/// move set off. The feed of each incident then says how many did, and the alerts' channels are
/// told once of all that moved with `by`: the incident itself, or the episode that took the
/// incidents along.
pub(crate) fn follow_incidents(
    ctx: HookContext<'_>,
    pool: &PgPool,
    feeds: &RecordFeeds,
    incidents: Vec<LeadingIncident>,
    by: TakenAlongBy,
) {
    if incidents.is_empty() {
        return;
    }
    let (service, table) = (ctx.service.clone(), ctx.table);
    let (pool, feeds) = (pool.clone(), feeds.clone());
    on_their_way::start(async move {
        let ctx = HookContext {
            service: &service,
            table,
        };
        let mut moved = Vec::new();
        for LeadingIncident { incident, steps } in incidents {
            let following = follow(ctx, &pool, &incident.record, steps.left());
            let ((), taken) = take_along(ALERTS, following).await;
            write_linked_alerts_moved(ctx, &feeds, &incident, &taken.moved).await;
            moved.extend(taken.moved);
            steps.end().await;
        }
        tell(ctx, &feeds, by, moved).await;
    });
}

/// Moves every alert linked to an incident where the incident takes it. One that cannot be moved is
/// logged and `left`, and the others go on.
async fn follow(ctx: HookContext<'_>, pool: &PgPool, incident: &WorkspaceRecord, left: &StepsLeft) {
    let failed = |alert_id: Option<Uuid>, error: DbError| {
        left.leave_unless_refused(&error);
        tracing::error!(
            project_id = %incident.project_id,
            incident_id = %incident.id,
            alert_id = alert_id.map(tracing::field::display),
            error = %error,
            "an alert could not follow the incident it is linked to"
        );
    };
    let lead = match Lead::read(pool, incident).await {
        Ok(Some(lead)) => lead,
        Ok(None) => return,
        Err(error) => return failed(None, error),
    };
    let alerts = match lead.linked_alerts(pool).await {
        Ok(alerts) => alerts,
        Err(error) => return failed(None, error),
    };
    futures::stream::iter(alerts)
        .for_each_concurrent(MOVED_AT_ONCE, |alert_id| {
            let moving = lead.take_alert(ctx, pool, alert_id);
            async move {
                if let Err(error) = moving.await {
                    failed(Some(alert_id), error);
                }
            }
        })
        .await;
}

/// Has an alert that was linked just now follow its incident, which may be acknowledged or
/// resolved already.
pub(crate) async fn follow_as_linked(
    ctx: HookContext<'_>,
    pool: &PgPool,
    incident: &WorkspaceRecord,
    alert_id: Uuid,
) -> Result<(), DbError> {
    match Lead::read(pool, incident).await? {
        Some(lead) => lead.take_alert(ctx, pool, alert_id).await,
        None => Ok(()),
    }
}

/// An incident, and where it takes its alerts in the state it is in.
struct Lead {
    project_id: Uuid,
    incident_id: Uuid,
    /// "Incident INC-7".
    name: String,
    is_resolved: bool,
    incident_states: Vec<StateDefinition>,
    alert_states: Vec<StateDefinition>,
    /// The states its alerts are acknowledged and resolved in, where the project's switches and
    /// the incident's own state ask for it.
    acknowledged: Option<String>,
    resolved: Option<String>,
}

impl Lead {
    /// None when the incident takes no alert anywhere.
    async fn read(pool: &PgPool, incident: &WorkspaceRecord) -> Result<Option<Self>, DbError> {
        let (Ok(project_id), Ok(incident_id)) = (
            Uuid::parse_str(&incident.project_id),
            Uuid::parse_str(&incident.id),
        ) else {
            return Ok(None);
        };
        let found: Option<(Uuid, String, bool, bool)> = sqlx::query_as(
            r#"SELECT i."currentIncidentStateId",
                      COALESCE(NULLIF(BTRIM(i."incidentNumberWithPrefix"), ''),
                               '#' || i."incidentNumber"::text, ''),
                      p."acknowledgeLinkedAlertsWhenIncidentAcknowledged",
                      p."resolveLinkedAlertsWhenIncidentResolved"
               FROM "Incident" i
               JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
               WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let Some((state_id, number, acknowledges, resolves)) = found else {
            return Ok(None);
        };
        if !acknowledges && !resolves {
            return Ok(None);
        }
        let incident_states = states_of(pool, "IncidentState", project_id).await?;
        let state_id = state_id.to_string();
        let is_resolved = is_resolved_among(&incident_states, &state_id);
        let acknowledges = acknowledges && is_acknowledged_among(&incident_states, &state_id);
        let resolves = resolves && is_resolved;
        if !acknowledges && !resolves {
            return Ok(None);
        }
        let alert_states = states_of(pool, "AlertState", project_id).await?;
        let first = |is_wanted: bool, is_it: fn(&StateDefinition) -> bool| {
            let state = alert_states.iter().find(|state| is_it(state));
            state.filter(|_| is_wanted).map(|state| state.id.clone())
        };
        Ok(Some(Self {
            project_id,
            incident_id,
            name: format!("Incident {number}").trim_end().to_string(),
            is_resolved,
            acknowledged: first(acknowledges, |state| state.is_acknowledged_state),
            resolved: first(resolves, |state| state.is_resolved_state),
            incident_states,
            alert_states,
        }))
    }

    async fn linked_alerts(&self, pool: &PgPool) -> Result<Vec<Uuid>, DbError> {
        sqlx::query_scalar(
            r#"SELECT DISTINCT "alertId" FROM "IncidentAlert"
               WHERE "incidentId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "alertId""#,
        )
        .bind(self.incident_id)
        .bind(self.project_id)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))
    }

    /// Moves an alert where the incident takes it.
    async fn take_alert(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        alert_id: Uuid,
    ) -> Result<(), DbError> {
        let Some(change) = self.change_of(pool, alert_id).await? else {
            return Ok(());
        };
        let timelines = table("AlertStateTimeline")?;
        let root = InteractionProps::root();
        let changed = ctx.service.create(timelines, change, &root, Vec::new());
        let Err(error) = changed.await else {
            return Ok(());
        };
        // Another of its incidents may have taken it there in the meantime.
        match self.change_of(pool, alert_id).await? {
            Some(_) => Err(error),
            None => Ok(()),
        }
    }

    /// The change that moves an alert, as it and the other incidents it is linked to are now, where
    /// the incident takes it. OneUptime moves it: its owners are not told (`isOwnerNotified`).
    async fn change_of(&self, pool: &PgPool, alert_id: Uuid) -> Result<Option<PgRow>, DbError> {
        let found: Option<(Uuid, Vec<Uuid>)> = sqlx::query_as(
            r#"SELECT a."currentAlertStateId",
                      ARRAY(SELECT other."currentIncidentStateId"
                            FROM "IncidentAlert" link
                            JOIN "Incident" other
                              ON other."_id" = link."incidentId" AND other."deletedAt" IS NULL
                            WHERE link."alertId" = a."_id" AND link."incidentId" <> $3
                              AND link."projectId" = $2 AND link."deletedAt" IS NULL)
               FROM "Alert" a
               WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .bind(self.project_id)
        .bind(self.incident_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let Some((state_id, other_incidents)) = found else {
            return Ok(None);
        };
        let state_id = state_id.to_string();
        if !self.alert_states.iter().any(|state| state.id == state_id) {
            return Err(DbError::BadData(
                "the alert is in a state that its project does not have".to_string(),
            ));
        }
        let is_held_open = other_incidents
            .iter()
            .any(|state| !is_resolved_among(&self.incident_states, &state.to_string()));
        let target = self.target(&state_id, is_held_open);
        Ok(target.map(|(state_id, cause)| {
            object([
                ("projectId", json!(self.project_id)),
                ("alertId", json!(alert_id)),
                ("alertStateId", json!(state_id)),
                ("startsAt", json!(now_text())),
                ("rootCause", json!(cause)),
                ("isOwnerNotified", json!(true)),
            ])
        }))
    }

    /// The state an alert in `state_id` goes into, and why (`chooseLinkedAlertTargetState`): it is
    /// resolved, unless another incident that is still open holds it, and else acknowledged. One
    /// that is there already, or further along, stays.
    fn target(&self, state_id: &str, is_held_open: bool) -> Option<(&str, String)> {
        let states = &self.alert_states;
        let resolved = self.resolved.as_deref();
        if let Some(resolved) = resolved.filter(|_| !is_held_open) {
            if !is_resolved_among(states, state_id) {
                return Some((resolved, self.cause("Resolved", "resolved")));
            }
        }
        let acknowledged = self.acknowledged.as_deref()?;
        if is_acknowledged_among(states, state_id) {
            return None;
        }
        let incident_was = if self.is_resolved {
            "resolved"
        } else {
            "acknowledged"
        };
        Some((acknowledged, self.cause("Acknowledged", incident_was)))
    }

    /// The Dashboard knows these causes, and shows them in its reader's language
    /// (`StatusChangeNotes`).
    fn cause(&self, alert_was: &str, incident_was: &str) -> String {
        FeedMarkdown::template(
            &["", " because linked ", " was ", "."],
            &[
                MarkdownArg::Text(alert_was),
                MarkdownArg::Text(&self.name),
                MarkdownArg::Text(incident_was),
            ],
        )
        .into_string()
    }
}

async fn states_of(
    pool: &PgPool,
    state_table: &str,
    project_id: Uuid,
) -> Result<Vec<StateDefinition>, DbError> {
    load_state_definitions(pool, state_table, project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))
}

/// Resolves the incidents that an alert, resolved just now, was the last unresolved one of, when
/// the project wants that (`resolveLinkedIncidentsIfAllAlertsResolved`). Their owners are told, and
/// their status page subscribers when they were told of the incident. One that cannot be resolved
/// is logged and `left`, and the others go on.
pub(crate) async fn resolve_incidents_of(
    ctx: HookContext<'_>,
    pool: &PgPool,
    alert_states: &[StateDefinition],
    (project_id, alert_id): (Uuid, Uuid),
    left: &StepsLeft,
) -> Result<(), DbError> {
    let incidents: Vec<(Uuid, Uuid, bool, Vec<Uuid>)> = sqlx::query_as(
        r#"SELECT i."_id", i."currentIncidentStateId",
                  NOT COALESCE(i."isPrivate", FALSE)
                    AND COALESCE(i."shouldStatusPageSubscribersBeNotifiedOnIncidentCreated", TRUE),
                  ARRAY(SELECT a."currentAlertStateId"
                        FROM "IncidentAlert" link
                        JOIN "Alert" a ON a."_id" = link."alertId" AND a."deletedAt" IS NULL
                        WHERE link."incidentId" = i."_id" AND link."projectId" = $1
                          AND link."deletedAt" IS NULL)
           FROM "Incident" i
           JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
           WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
             AND p."resolveIncidentWhenAllLinkedAlertsResolved"
             AND i."_id" IN (SELECT "incidentId" FROM "IncidentAlert"
                             WHERE "alertId" = $2 AND "projectId" = $1 AND "deletedAt" IS NULL)
           ORDER BY i."_id""#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if incidents.is_empty() {
        return Ok(());
    }
    let states = states_of(pool, "IncidentState", project_id).await?;
    let Some(resolved) = states.iter().find(|state| state.is_resolved_state) else {
        return Ok(());
    };
    for (incident_id, state_id, tells_subscribers, alerts) in incidents {
        let is_open = |alert: &Uuid| !is_resolved_among(alert_states, &alert.to_string());
        let is_with_the_last = !alerts.is_empty() && !alerts.iter().any(is_open);
        if !is_with_the_last || is_resolved_among(&states, &state_id.to_string()) {
            continue;
        }
        let row = object([
            ("projectId", json!(project_id)),
            ("incidentId", json!(incident_id)),
            ("incidentStateId", json!(resolved.id)),
            ("startsAt", json!(now_text())),
            (
                "rootCause",
                json!("Resolved automatically because all linked alerts were resolved."),
            ),
            (
                "shouldStatusPageSubscribersBeNotified",
                json!(tells_subscribers),
            ),
        ]);
        let root = InteractionProps::root();
        let timelines = table("IncidentStateTimeline")?;
        let Err(error) = ctx.service.create(timelines, row, &root, Vec::new()).await else {
            continue;
        };
        // An alert that was resolved at the same time may have resolved it.
        if !is_incident_resolved(pool, project_id, incident_id).await {
            left.leave_unless_refused(&error);
            tracing::error!(
                %project_id,
                %incident_id,
                %alert_id,
                error = %error,
                "an incident could not be resolved with the last of its linked alerts"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(prefix: &str) -> Vec<StateDefinition> {
        [
            "created",
            "acknowledged",
            "monitoring",
            "resolved",
            "closed",
        ]
        .iter()
        .zip(1..)
        .map(|(name, order)| StateDefinition {
            id: format!("{prefix}-{name}"),
            project_id: "p".to_string(),
            name: name.to_string(),
            order: Some(order),
            is_created_state: *name == "created",
            is_acknowledged_state: *name == "acknowledged",
            is_resolved_state: *name == "resolved",
        })
        .collect()
    }

    fn lead(is_resolved: bool, acknowledges: bool, resolves: bool) -> Lead {
        Lead {
            project_id: Uuid::nil(),
            incident_id: Uuid::nil(),
            name: "Incident INC-42".to_string(),
            is_resolved,
            incident_states: states("incident"),
            alert_states: states("alert"),
            acknowledged: acknowledges.then(|| "alert-acknowledged".to_string()),
            resolved: resolves.then(|| "alert-resolved".to_string()),
        }
    }

    /// Where an incident takes an alert: the guide "Linked alerts", "How the switches behave".
    #[test]
    fn an_alert_goes_with_its_incident_unless_another_one_holds_it_open() {
        let (acknowledged, resolved) = ("alert-acknowledged", "alert-resolved");
        for (is_resolved, switches, alert, is_held_open, goes_to) in [
            // The incident is acknowledged.
            (false, (true, false), "created", false, Some(acknowledged)),
            (false, (true, false), "created", true, Some(acknowledged)),
            (false, (true, false), "acknowledged", false, None),
            (false, (true, false), "monitoring", false, None),
            // It is resolved.
            (true, (true, true), "created", false, Some(resolved)),
            (true, (true, true), "monitoring", false, Some(resolved)),
            (true, (true, true), "resolved", false, None),
            (true, (true, true), "closed", false, None),
            // Another incident holds the alert open.
            (true, (true, true), "created", true, Some(acknowledged)),
            (true, (true, true), "acknowledged", true, None),
            (true, (false, true), "created", true, None),
            // Only the acknowledge switch is on.
            (true, (true, false), "created", false, Some(acknowledged)),
        ] {
            let lead = lead(is_resolved, switches.0, switches.1);
            let target = lead.target(&format!("alert-{alert}"), is_held_open);
            assert_eq!(
                target.as_ref().map(|(state, _)| *state),
                goes_to,
                "{is_resolved} {switches:?} {alert} {is_held_open}"
            );
        }
    }

    #[test]
    fn the_cause_names_the_incident() {
        for (lead, is_held_open, cause) in [
            (
                lead(false, true, false),
                false,
                "Acknowledged because linked Incident INC-42 was acknowledged.",
            ),
            (
                lead(true, true, true),
                false,
                "Resolved because linked Incident INC-42 was resolved.",
            ),
            (
                lead(true, true, true),
                true,
                "Acknowledged because linked Incident INC-42 was resolved.",
            ),
        ] {
            let target = lead.target("alert-created", is_held_open);
            assert_eq!(target.map(|(_, cause)| cause).as_deref(), Some(cause));
        }
    }
}
