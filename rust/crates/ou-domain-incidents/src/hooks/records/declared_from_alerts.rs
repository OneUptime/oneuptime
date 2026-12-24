//! What an incident declared from alerts does with them once it is made
//! (`IncidentService.linkAlertsDeclaredWithIncident`, `IncidentAlertService`): its feed names
//! them, each is linked to it, their owners own it too, and they are acknowledged, as the
//! declaration asked.
//!
//! The incident is saved by then, and the rest of what a new one gets comes after this, its
//! pages too. So an alert or an owner that fails is logged and left to the incident's follow-up
//! job, and everything else goes on. In a create that goes on, what follows from a link that was
//! written before is done as well.

use super::*;
use crate::rules::{tell_rule_executed, RULE_WAITED_KEY};

pub(super) async fn apply_carried_incident_alerts(
    ctx: HookContext<'_>,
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
    incident.log(&failures, alerts.alert_ids_to_link.len(), "linked to");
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
    incident.acknowledge(created, alerts).await;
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
    /// The alerts one step failed for, of how many.
    fn log(&self, failures: &[(&String, DbError)], alerts: usize, step: &str) {
        let (project_id, incident_id) = (self.project_id, self.incident_id);
        for (alert_id, error) in failures {
            tracing::error!(
                project_id,
                incident_id,
                error = %error,
                "Alert {alert_id} could not be {step} the incident declared from it"
            );
            self.left.leave_unless_refused(error);
        }
        if !failures.is_empty() {
            tracing::error!(
                project_id,
                incident_id,
                "{} of {alerts} alerts could not be {step} the incident declared from them",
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

    /// Acknowledges the alerts the declaration asked for, but those that are by now
    /// (`acknowledgeAlertsDeclaredWithIncident`).
    async fn acknowledge(&self, created: &PgRow, alerts: &CarriedIncidentAlerts) {
        let alert_ids = &alerts.alert_ids_to_acknowledge;
        let Some(state_id) = alerts.acknowledged_alert_state_id.as_deref() else {
            return;
        };
        if alert_ids.is_empty() {
            return;
        }
        let states = match project_states(self.ctx, &ALERT, self.project_id).await {
            Ok(states) => states,
            Err(error) => {
                tracing::error!(
                    project_id = self.project_id,
                    incident_id = self.incident_id,
                    error = %error,
                    "Acknowledging the alerts an incident was declared from failed"
                );
                self.left.leave();
                return;
            }
        };
        let cause = if created.get("isPrivate") == Some(&json!(true)) {
            "Acknowledged because a private incident was declared from this alert.".to_string()
        } else {
            let named = name_of(created);
            format!("Acknowledged because {named} was declared from this alert.")
        };
        let mut failures = Vec::new();
        for alert_id in alert_ids {
            if let Err(error) = self
                .acknowledge_alert(alert_id, state_id, &states, &cause)
                .await
            {
                failures.push((alert_id, error));
            }
        }
        self.log(&failures, alert_ids.len(), "acknowledged for");
    }

    async fn acknowledge_alert(
        &self,
        alert_id: &str,
        state_id: &str,
        states: &[StateDefinition],
        cause: &str,
    ) -> Result<(), DbError> {
        // As it is now: its link may have moved it already, or somebody else.
        let alert = find_rows(
            self.ctx,
            "Alert",
            object([
                ("_id", json!(alert_id)),
                ("projectId", json!(self.project_id)),
            ]),
            columns(&["currentAlertStateId"]),
            None,
            1,
        )
        .await?;
        let Some(alert) = alert.first() else {
            return refuse("The alert could not be found in this project.");
        };
        let state = id_of(alert, "currentAlertStateId");
        if !state.is_empty()
            && (is_acknowledged_among(states, &state) || is_resolved_among(states, &state))
        {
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
        self.ctx
            .service
            .create_with(table("AlertStateTimeline")?, create)
            .await
            .map(|_| ())
    }
}
