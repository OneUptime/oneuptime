//! An incident and the alerts linked to it stay in step, as three switches of their project say
//! (Node's `IncidentAlertService`): the alerts follow the incident when it is acknowledged or
//! resolved, and the incident is resolved with the last of its alerts.

use super::super::moved_by::MovedBy;
use super::super::moved_together::{take_along, MovedRecord, ALERTS};
use super::super::records::{Moved, MovingRecords, Record, ToMove};
use super::super::state_steps::StateSteps;
use super::*;
use crate::policy_runs::acknowledgement_clocks::read_last_moves;
use crate::policy_runs::execute_pending::PendingRecordKind;
use ou_markdown::{FeedMarkdown, MarkdownArg};

/// The alerts that incidents take along.
#[derive(Debug, Default)]
pub(super) struct LinkedAlong {
    /// Those that moved together.
    pub(super) moved: Vec<Moved>,
    /// Those that are still to move, each by itself.
    alone: Vec<ToMove>,
    leads: Vec<Lead>,
    /// The incidents that an alert is still to follow.
    pub(super) not_followed: HashSet<Uuid>,
}

/// Moves the alerts linked to `incident_ids`, which moved themselves, where one of these takes
/// them. The on-call runs and pages about them end as they move; `steps` keep their lines, for
/// whoever goes on with what else that sets off. One that cannot be moved is left, and keeps no
/// other from it.
pub(super) async fn take_linked_along(
    pool: &PgPool,
    (project_id, incident_ids): (Uuid, &[Uuid]),
    steps: &mut StateSteps,
) -> LinkedAlong {
    let mut linked = LinkedAlong::default();
    let read = async {
        let leads = Lead::read_all(pool, project_id, incident_ids).await?;
        let alerts = LinkedAlert::read_all(pool, project_id, &leads).await?;
        Ok::<_, DbError>((leads, alerts))
    };
    let (leads, alerts) = match read.await {
        Ok(read) => read,
        Err(error) => {
            steps.left().leave();
            linked.not_followed.extend(incident_ids);
            tracing::error!(
                %project_id,
                ?incident_ids,
                %error,
                "The alerts linked to incidents could not be read to follow them"
            );
            return linked;
        }
    };
    let Some(states) = leads.first().map(|lead| Arc::clone(&lead.alert_states)) else {
        return linked;
    };
    let to_move = alerts.iter().filter_map(|alert| alert.following(&leads));
    let to_move: Vec<ToMove> = to_move.collect();
    let by = steps.moved_by().clone();
    let records = MovingRecords {
        pool,
        record: Record::Alert,
        project_id,
        states: &states,
        by: &by,
    };
    let outcome = records.move_together(to_move, steps).await;
    if !outcome.left.is_empty() {
        steps.left().leave();
    }
    let left = outcome.left.iter().filter_map(|one| one.with_incident);
    linked.not_followed.extend(left);
    LinkedAlong {
        moved: outcome.moved,
        alone: outcome.alone,
        leads,
        ..linked
    }
}

impl LinkedAlong {
    /// Moves those that are still to move, each by itself: those that did, each with the incident
    /// it followed. One that cannot be moved is left of `steps`.
    pub(super) async fn move_alone(
        &mut self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        steps: &StateSteps,
    ) -> Vec<(Uuid, MovedRecord)> {
        let mut moved = Vec::new();
        for one in std::mem::take(&mut self.alone) {
            let is_its = |lead: &&Lead| Some(lead.incident_id) == one.with_incident;
            let Some(lead) = self.leads.iter().find(is_its) else {
                continue;
            };
            let incident_id = lead.incident_id;
            let moving = lead.take_alert(ctx, pool, one.record_id, steps.moved_by());
            let (is_moved, taken) = take_along(ALERTS, moving).await;
            if let Err(error) = is_moved {
                steps.left().leave_unless_refused(&error);
                if !error.is_refusal() {
                    self.not_followed.insert(incident_id);
                }
                tracing::error!(
                    project_id = %lead.project_id,
                    %incident_id,
                    alert_id = %one.record_id,
                    %error,
                    "an alert could not follow the incident it is linked to"
                );
            }
            moved.extend((taken.moved.into_iter()).map(|alert| (incident_id, alert)));
        }
        moved
    }
}

/// Whether an incident takes the alerts linked to it anywhere in the state it is in now.
pub(crate) async fn takes_alerts_along(
    pool: &PgPool,
    incident: &WorkspaceRecord,
) -> Result<bool, DbError> {
    Ok(Lead::read(pool, incident).await?.is_some())
}

/// Has an alert that was linked just now follow its incident, which may be acknowledged or
/// resolved already, for whoever did that.
pub(crate) async fn follow_as_linked(
    ctx: HookContext<'_>,
    pool: &PgPool,
    incident: &WorkspaceRecord,
    alert_id: Uuid,
) -> Result<(), DbError> {
    let Some(lead) = Lead::read(pool, incident).await? else {
        return Ok(());
    };
    let by = lead.moved_by(pool).await?;
    lead.take_alert(ctx, pool, alert_id, &by).await
}

const STATE_UNKNOWN: &str = "the alert is in a state that its project does not have";

/// An incident, and where it takes its alerts in the state it is in.
#[derive(Debug)]
struct Lead {
    project_id: Uuid,
    incident_id: Uuid,
    /// "Incident INC-7".
    name: String,
    is_resolved: bool,
    incident_states: Arc<[StateDefinition]>,
    alert_states: Arc<[StateDefinition]>,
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
        let mut leads = Self::read_all(pool, project_id, &[incident_id]).await?;
        Ok(leads.pop())
    }

    /// Those of `incident_ids` that take their alerts anywhere.
    async fn read_all(
        pool: &PgPool,
        project_id: Uuid,
        incident_ids: &[Uuid],
    ) -> Result<Vec<Self>, DbError> {
        if incident_ids.is_empty() {
            return Ok(Vec::new());
        }
        let found: Vec<(Uuid, Uuid, String, bool, bool)> = sqlx::query_as(
            r#"SELECT i."_id", i."currentIncidentStateId",
                      COALESCE(NULLIF(BTRIM(i."incidentNumberWithPrefix"), ''),
                               '#' || i."incidentNumber"::text, ''),
                      p."acknowledgeLinkedAlertsWhenIncidentAcknowledged",
                      p."resolveLinkedAlertsWhenIncidentResolved"
               FROM "Incident" i
               JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
               WHERE i."_id" = ANY($1) AND i."projectId" = $2 AND i."deletedAt" IS NULL
                 AND (p."acknowledgeLinkedAlertsWhenIncidentAcknowledged"
                      OR p."resolveLinkedAlertsWhenIncidentResolved")
               ORDER BY i."incidentNumber", i."_id""#,
        )
        .bind(incident_ids)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let incident_states = states_of(pool, "IncidentState", project_id).await?;
        let incident_states: Arc<[StateDefinition]> = incident_states.into();
        let alert_states = states_of(pool, "AlertState", project_id).await?;
        let alert_states: Arc<[StateDefinition]> = alert_states.into();
        let first = |is_wanted: bool, is_it: fn(&StateDefinition) -> bool| {
            let state = alert_states.iter().find(|state| is_it(state));
            state.filter(|_| is_wanted).map(|state| state.id.clone())
        };
        let leads = found.into_iter().filter_map(
            |(incident_id, state_id, number, acknowledges, resolves)| {
                let state_id = state_id.to_string();
                let is_resolved = is_resolved_among(&incident_states, &state_id);
                let is_acknowledged = is_acknowledged_among(&incident_states, &state_id);
                let acknowledges = acknowledges && is_acknowledged;
                let resolves = resolves && is_resolved;
                (acknowledges || resolves).then(|| Self {
                    project_id,
                    incident_id,
                    name: format!("Incident {number}").trim_end().to_string(),
                    is_resolved,
                    acknowledged: first(acknowledges, |state| state.is_acknowledged_state),
                    resolved: first(resolves, |state| state.is_resolved_state),
                    incident_states: Arc::clone(&incident_states),
                    alert_states: Arc::clone(&alert_states),
                })
            },
        );
        Ok(leads.collect())
    }

    /// Which person moved the incident to where it takes its alerts.
    async fn moved_by(&self, pool: &PgPool) -> Result<MovedBy, DbError> {
        let kind = PendingRecordKind::Incident;
        let moves = read_last_moves(pool, self.project_id, kind, self.incident_id).await;
        let moves = moves.map_err(|error| DbError::Database(error.to_string()))?;
        let move_there = if self.is_resolved {
            moves.resolution
        } else {
            moves.acknowledgement
        };
        let person = move_there.and_then(|moved| moved.by_user_id);
        Ok(MovedBy::named(person, None))
    }

    /// Moves an alert where the incident takes it, for whoever moved that one, `by`.
    async fn take_alert(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        alert_id: Uuid,
        by: &MovedBy,
    ) -> Result<(), DbError> {
        let Some(change) = self.change_of(pool, alert_id).await? else {
            return Ok(());
        };
        let timelines = table("AlertStateTimeline")?;
        let changed = ctx.service.create_with(timelines, by.line_along(change));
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
    /// the incident takes it: none once it is not linked to the incident. OneUptime moves it: its
    /// owners are not told (`isOwnerNotified`).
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
               WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL
                 AND EXISTS (SELECT 1 FROM "IncidentAlert" own
                             WHERE own."alertId" = a."_id" AND own."incidentId" = $3
                               AND own."projectId" = $2 AND own."deletedAt" IS NULL)"#,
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
        if !self.may_take_from(&state_id) {
            return Err(DbError::BadData(STATE_UNKNOWN.to_string()));
        }
        let target = self.target(&state_id, self.is_any_open(&other_incidents));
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

    /// Whether an alert in the state `state_id` is in one its project has.
    fn may_take_from(&self, state_id: &str) -> bool {
        self.alert_states.iter().any(|state| state.id == state_id)
    }

    /// Whether one of these states of incidents is of an open one, which keeps its alerts open.
    fn is_any_open<'s>(&self, states: impl IntoIterator<Item = &'s Uuid>) -> bool {
        (states.into_iter())
            .any(|state| !is_resolved_among(&self.incident_states, &state.to_string()))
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

/// An alert, its state, and the incidents it is linked to, each with its own.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LinkedAlert {
    id: Uuid,
    state_id: Uuid,
    incidents: Vec<(Uuid, Uuid)>,
}

impl LinkedAlert {
    /// The alerts linked to the incidents of `leads`.
    async fn read_all(
        pool: &PgPool,
        project_id: Uuid,
        leads: &[Lead],
    ) -> Result<Vec<Self>, DbError> {
        if leads.is_empty() {
            return Ok(Vec::new());
        }
        let incident_ids: Vec<Uuid> = leads.iter().map(|lead| lead.incident_id).collect();
        let found: Vec<(Uuid, Uuid, Vec<Uuid>, Vec<Uuid>)> = sqlx::query_as(
            r#"SELECT a."_id", a."currentAlertStateId",
                      ARRAY_AGG(i."_id" ORDER BY i."_id"),
                      ARRAY_AGG(i."currentIncidentStateId" ORDER BY i."_id")
               FROM "Alert" a
               JOIN "IncidentAlert" link
                 ON link."alertId" = a."_id" AND link."projectId" = $2 AND link."deletedAt" IS NULL
               JOIN "Incident" i ON i."_id" = link."incidentId" AND i."deletedAt" IS NULL
               WHERE a."projectId" = $2 AND a."deletedAt" IS NULL
                 AND a."_id" IN (SELECT "alertId" FROM "IncidentAlert"
                                 WHERE "incidentId" = ANY($1) AND "projectId" = $2
                                   AND "deletedAt" IS NULL)
               GROUP BY a."_id", a."currentAlertStateId""#,
        )
        .bind(incident_ids)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let alerts = found
            .into_iter()
            .map(|(id, state_id, incident_ids, their_states)| Self {
                id,
                state_id,
                incidents: incident_ids.into_iter().zip(their_states).collect(),
            });
        Ok(alerts.collect())
    }

    /// Its move with the first of `leads` that takes it anywhere.
    fn following(&self, leads: &[Lead]) -> Option<ToMove> {
        let state_id = self.state_id.to_string();
        let is_linked = |lead: &&Lead| self.incidents.iter().any(|(id, _)| *id == lead.incident_id);
        leads.iter().filter(is_linked).find_map(|lead| {
            let others = self
                .incidents
                .iter()
                .filter(|(id, _)| *id != lead.incident_id);
            let is_held_open = lead.is_any_open(others.map(|(_, state)| state));
            if !lead.may_take_from(&state_id) {
                tracing::error!(
                    project_id = %lead.project_id,
                    incident_id = %lead.incident_id,
                    alert_id = %self.id,
                    "{STATE_UNKNOWN}"
                );
                return None;
            }
            let (to, cause) = lead.target(&state_id, is_held_open)?;
            Some(ToMove {
                record_id: self.id,
                from: self.state_id,
                to: Uuid::parse_str(to).ok()?,
                cause,
                with_incident: Some(lead.incident_id),
            })
        })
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
    defer_state_change_feed: bool,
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
        let timelines = table("IncidentStateTimeline")?;
        let mut create = CreateBy::new(row, InteractionProps::root());
        create.defer_state_change_feed = defer_state_change_feed;
        let Err(error) = ctx.service.create_with(timelines, create).await else {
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
            incident_states: states("incident").into(),
            alert_states: states("alert").into(),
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
    fn an_alert_of_several_incidents_goes_with_the_first_that_takes_it() {
        let [open, resolved] = [1, 2].map(Uuid::from_u128);
        let states: Arc<[StateDefinition]> = [(open, false), (resolved, true)]
            .map(|(id, is_resolved_state)| StateDefinition {
                id: id.to_string(),
                project_id: "p".to_string(),
                name: "State".to_string(),
                order: Some(if is_resolved_state { 2 } else { 1 }),
                is_created_state: !is_resolved_state,
                is_acknowledged_state: false,
                is_resolved_state,
            })
            .into();
        let [first, second, other] = [11, 12, 13].map(Uuid::from_u128);
        let leads = [first, second].map(|incident_id| Lead {
            incident_id,
            incident_states: Arc::clone(&states),
            alert_states: Arc::clone(&states),
            resolved: Some(resolved.to_string()),
            ..lead(true, false, false)
        });
        for (is_in, incidents, goes_with) in [
            (
                open,
                vec![(second, resolved), (first, resolved)],
                Some(first),
            ),
            (open, vec![(second, resolved)], Some(second)),
            (resolved, vec![(first, resolved)], None),
            // Another incident holds it open, or it is linked to neither.
            (open, vec![(first, resolved), (other, open)], None),
            (open, vec![(other, resolved)], None),
        ] {
            let alert = LinkedAlert {
                id: Uuid::from_u128(21),
                state_id: is_in,
                incidents,
            };
            let goes = alert.following(&leads);
            let goes = goes.map(|goes| (goes.from, goes.to, goes.with_incident));
            let expected = goes_with.map(|incident| (is_in, resolved, Some(incident)));
            assert_eq!(goes, expected, "{alert:?}");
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
