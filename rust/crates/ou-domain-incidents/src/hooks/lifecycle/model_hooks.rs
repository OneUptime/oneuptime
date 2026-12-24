use super::*;

// ============================================================================
// IncidentAlert Hooks (`linkedAlertCount`, feeds, bring alert along on link)
// ============================================================================

pub(super) struct IncidentAlertHooks {
    pub(super) postgres: Option<PgPool>,
    /// What the links' entries are written, and the incident's channels told, with.
    pub(super) feeds: RecordFeeds,
}

/// `miscDataProps` key on an `IncidentAlert` create: the link is one of those written while an
/// incident is declared from alerts, so the incident gets one "Declared from N alerts" entry
/// ([`write_declared_from_alerts`]) instead of an "Alert Linked" entry - and a post in its
/// channels - for each (`INCIDENT_ALERT_DECLARED_WITH_INCIDENT_KEY`). Honoured for OneUptime's own
/// writes only: an API client must not be able to link an alert without the incident's entry.
pub(crate) const DECLARED_WITH_INCIDENT_KEY: &str = "declaredWithIncident";

/// A record of a link as its entries name it: its kind and number, its page, its title, and
/// whether it is private.
pub(super) struct LinkedRecord {
    pub(super) label: String,
    pub(super) link: String,
    pub(super) title: Option<String>,
    pub(super) is_private: bool,
}

impl LinkedRecord {
    /// The record `id` of `event_type` (an incident or an alert), read as OneUptime; by its kind
    /// alone when it cannot be read.
    pub(super) async fn read(
        service: &PgService,
        feeds: &RecordFeeds,
        record: &WorkspaceRecord,
    ) -> Self {
        let (label, number_column, table_name) = match record.event_type {
            WorkspaceEventType::Incident => ("Incident", "incidentNumber", "Incident"),
            _ => ("Alert", "alertNumber", "Alert"),
        };
        let prefixed = format!("{number_column}WithPrefix");
        let row = match (table(table_name), Uuid::parse_str(&record.id)) {
            (Ok(record_table), Ok(id)) => service
                .find_one_by_id(
                    record_table,
                    id,
                    Some(&columns(&[number_column, &prefixed, "title", "isPrivate"])),
                    &InteractionProps::root(),
                )
                .await
                .ok()
                .flatten(),
            _ => None,
        };
        let row = row.unwrap_or_default();
        Self {
            label: with_number(label, &display_number(&row, number_column)),
            link: feeds.link(record),
            title: row.get("title").and_then(Value::as_str).map(str::to_string),
            is_private: row.get("isPrivate") == Some(&json!(true)),
        }
    }

    /// As the other record's entries name it (`describeLinkedRecord`).
    pub(super) fn mention(&self, private_noun: &str) -> Mention {
        linked_mention(
            &self.label,
            &self.link,
            self.title.as_deref(),
            self.is_private.then_some(private_noun),
        )
    }
}

pub(super) struct IncidentAlertLinkEntry<'a> {
    pub(super) project_id: &'a str,
    pub(super) incident_id: &'a str,
    pub(super) alert_id: &'a str,
    pub(super) is_linked: bool,
    pub(super) user_id: Option<&'a str>,
    pub(super) props: &'a InteractionProps,
    pub(super) write_incident_entry: bool,
}

/// The entries of an alert linked to an incident, or unlinked from it, in Node's words
/// (`IncidentAlertService.createLinkFeedItems`): the incident's, posted in its channels opening
/// with who made the change, unless the link was written as the incident was declared from its
/// alerts (`write_incident_entry` false); and the alert's.
pub(super) async fn write_link_entries(
    service: &PgService,
    feeds: &RecordFeeds,
    entry: IncidentAlertLinkEntry<'_>,
) {
    let IncidentAlertLinkEntry {
        project_id,
        incident_id,
        alert_id,
        is_linked,
        user_id,
        props,
        write_incident_entry,
    } = entry;
    let incident = WorkspaceRecord::new(project_id, WorkspaceEventType::Incident, incident_id);
    let alert = WorkspaceRecord::new(project_id, WorkspaceEventType::Alert, alert_id);
    let incident_named = LinkedRecord::read(service, feeds, &incident).await;
    let alert_named = LinkedRecord::read(service, feeds, &alert).await;
    let color = if is_linked { YELLOW_500 } else { GRAY_500 };
    let user_id = user_id
        .filter(|id| !id.is_empty())
        .or(props.user_id.as_deref())
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    if write_incident_entry {
        let incident_subject =
            linked_mention(&incident_named.label, &incident_named.link, None, None);
        let said = alert_link_changed(
            is_linked,
            &alert_named.mention("alert"),
            &incident_subject.subject,
        );
        let event_type = if is_linked {
            "AlertLinked"
        } else {
            "AlertUnlinked"
        };
        let entry = RecordEntry::new(event_type, said)
            .color(color)
            .made_by_actor(user_id.clone(), FeedApiKeyActor::from_props(props))
            .posted_with_author();
        feeds.write(service, &incident, entry).await;
    }
    let said = incident_link_changed(is_linked, &incident_named.mention("incident"));
    let event_type = if is_linked {
        "LinkedToIncident"
    } else {
        "UnlinkedFromIncident"
    };
    let entry = RecordEntry::new(event_type, said)
        .color(color)
        .made_by_actor(user_id, FeedApiKeyActor::default());
    feeds.write(service, &alert, entry).await;
}

/// Whether an alert's feed says that it was linked to the incident, the last thing that is done
/// about a link ([`write_link_entries`]).
async fn has_link_entry(
    service: &PgService,
    feeds: &RecordFeeds,
    project_id: &str,
    incident_id: &str,
    alert_id: &str,
) -> Result<bool, DbError> {
    let incident = WorkspaceRecord::new(project_id, WorkspaceEventType::Incident, incident_id);
    let alert = WorkspaceRecord::new(project_id, WorkspaceEventType::Alert, alert_id);
    let named = LinkedRecord::read(service, feeds, &incident).await;
    let told = incident_link_changed(true, &named.mention("incident"));
    feeds
        .has_entry(service, &alert, "LinkedToIncident", |said| said == told)
        .await
}

/// The one entry of an incident declared from alerts, in its feed and its channels
/// (`IncidentAlertService.createDeclaredFromAlertsFeedItem`): the alerts among `alert_ids` that
/// can be found, in that order, headed with the alert incident rule that declared it when one
/// did (`declared_by`: its name, and its id when the incident names it). Written before the
/// incident's "Incident Created" entry, so it is the first line of its feed; its post waits for
/// the Created card and says nothing new where the card shows its alerts and rule. Nothing is
/// written when none of the alerts can be found.
pub(crate) async fn write_declared_from_alerts(
    service: &PgService,
    feeds: &RecordFeeds,
    incident: &WorkspaceRecord,
    alert_ids: &[String],
    (user_id, props): (Option<&str>, &InteractionProps),
    declared_by: (Option<&str>, Option<&str>),
    feed_starts_at: Option<DateTime<Utc>>,
) {
    // Written once: the create may go on after its server stopped.
    let is_written = feeds.has_entry(service, incident, "AlertLinked", |said| {
        said.contains("Declared from ")
    });
    if matches!(is_written.await, Ok(true)) {
        return;
    }
    let mut mentions = Vec::new();
    let mut found = Vec::new();
    for alert_id in alert_ids {
        let alert = WorkspaceRecord::new(&incident.project_id, WorkspaceEventType::Alert, alert_id);
        let exists = match (table("Alert"), Uuid::parse_str(alert_id)) {
            (Ok(alert_table), Ok(id)) => service
                .find_one_by_id(
                    alert_table,
                    id,
                    Some(&columns(&["projectId"])),
                    &InteractionProps::root(),
                )
                .await
                .ok()
                .flatten()
                .is_some_and(|row| {
                    id_of(&row, "projectId").eq_ignore_ascii_case(&incident.project_id)
                }),
            _ => false,
        };
        if exists {
            mentions.push(
                LinkedRecord::read(service, feeds, &alert)
                    .await
                    .mention("alert"),
            );
            found.push(alert_id.clone());
        }
    }
    if mentions.is_empty() {
        return;
    }
    let (rule_name, rule_id) = declared_by;
    let rule_name = rule_name.map(str::trim).filter(|name| !name.is_empty());
    let said = declared_from_alerts(&mentions, rule_name);
    let mut entry = RecordEntry::new("AlertLinked", said)
        .color(YELLOW_500)
        .made_by_actor(
            user_id.filter(|id| !id.is_empty()).map(str::to_string),
            FeedApiKeyActor::from_props(props),
        )
        .posted_with_author();
    // A millisecond before "Incident Created", which is filed when the incident was created: the
    // first line of its feed (`getDeclaredFromAlertsAt`).
    if let Some(starts_at) = feed_starts_at {
        entry = entry.at(starts_at - chrono::Duration::milliseconds(1));
    }
    // A rule named without its id is posted wherever its rules send it, card or not.
    if rule_name.is_none() || rule_id.is_some() {
        let mut facts: Vec<String> = found
            .iter()
            .map(|alert_id| ou_model_hooks::card_facts::linked_alert(alert_id))
            .collect();
        if let (Some(_), Some(rule_id)) = (rule_name, rule_id) {
            facts.push(ou_model_hooks::card_facts::alert_incident_rule(rule_id));
        }
        entry = entry.shown_on_card_as(facts);
    }
    feeds.write(service, incident, entry).await;
}

#[derive(Debug)]
pub(super) struct DeletedIncidentAlerts {
    pub(super) rows: Vec<PgRow>,
}

pub(super) async fn recount_linked_alerts(pool: &PgPool, incident_id: Uuid) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "Incident"
           SET "linkedAlertCount" = (
               SELECT COUNT(*)::int
               FROM "IncidentAlert" ia
               JOIN "Alert" a ON a."_id" = ia."alertId" AND a."deletedAt" IS NULL
               WHERE ia."incidentId" = $1 AND ia."deletedAt" IS NULL
           ),
           "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(())
}

#[async_trait]
impl ModelHooks for IncidentAlertHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = id_of(&created, "projectId");
        let incident_id = id_of(&created, "incidentId");
        let alert_id = id_of(&created, "alertId");
        if project_id.is_empty() || incident_id.is_empty() || alert_id.is_empty() {
            return Ok(created);
        }
        if on_create.resumed.is_some()
            && has_link_entry(
                ctx.service,
                &self.feeds,
                &project_id,
                &incident_id,
                &alert_id,
            )
            .await?
        {
            return Ok(created);
        }

        if let (Some(pool), Ok(proj_uuid), Ok(inc_uuid), Ok(alert_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&incident_id),
            Uuid::parse_str(&alert_id),
        ) {
            if let Err(err) = recount_linked_alerts(pool, inc_uuid).await {
                tracing::error!(incident_id = %inc_uuid, error = %err, "Failed updating Incident.linkedAlertCount on link");
            }
            if let Err(err) = sqlx::query(
                r#"UPDATE "Incident" SET "lastAlertLinkedAt" = NOW() WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_uuid)
            .execute(pool)
            .await
            {
                tracing::error!(incident_id = %inc_uuid, error = %err, "Failed updating Incident.lastAlertLinkedAt");
            }

            // Bring newly linked alert along if the incident is already acknowledged or resolved.
            if let Ok(Some(cur_inc_state)) = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "currentIncidentStateId"
                   FROM "Incident"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_uuid)
            .bind(proj_uuid)
            .fetch_optional(pool)
            .await
            {
                if let Ok(inc_states) =
                    load_state_definitions(pool, "IncidentState", proj_uuid).await
                {
                    let inc_str = cur_inc_state.to_string();
                    let is_res = is_resolved_among(&inc_states, &inc_str);
                    let is_ack = is_acknowledged_among(&inc_states, &inc_str);
                    if is_res || is_ack {
                        let settings: Option<(bool, bool)> = sqlx::query_as(
                            r#"SELECT COALESCE("acknowledgeLinkedAlertsWhenIncidentAcknowledged", TRUE),
                                      COALESCE("resolveLinkedAlertsWhenIncidentResolved", TRUE)
                               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        )
                        .bind(proj_uuid)
                        .fetch_optional(pool)
                        .await
                        .ok()
                        .flatten();
                        let (ack_on, res_on) = settings.unwrap_or((true, true));
                        let want_res = is_res && res_on;
                        let want_ack = !want_res && is_ack && ack_on;
                        if want_res || want_ack {
                            if let Ok(alert_states) =
                                load_state_definitions(pool, "AlertState", proj_uuid).await
                            {
                                let target = if want_res {
                                    alert_states.iter().find(|s| s.is_resolved_state)
                                } else {
                                    alert_states.iter().find(|s| s.is_acknowledged_state)
                                };
                                let cur_alert: Option<Uuid> = sqlx::query_scalar(
                                    r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                                )
                                .bind(alert_uuid)
                                .fetch_optional(pool)
                                .await
                                .ok()
                                .flatten();
                                if let (Some(target_st), Some(cur_a)) = (target, cur_alert) {
                                    let cur_a_str = cur_a.to_string();
                                    let needs_move = if want_res {
                                        !is_resolved_among(&alert_states, &cur_a_str)
                                    } else {
                                        !is_acknowledged_among(&alert_states, &cur_a_str)
                                            && !is_resolved_among(&alert_states, &cur_a_str)
                                    };
                                    if needs_move {
                                        if let Ok(tl_tbl) = table("AlertStateTimeline") {
                                            let row = object([
                                                ("projectId", json!(project_id)),
                                                ("alertId", json!(alert_id)),
                                                ("alertStateId", json!(&target_st.id)),
                                                ("startsAt", json!(now_text())),
                                                (
                                                    "rootCause",
                                                    json!(if want_res {
                                                        "Alert resolved because it was linked to a resolved incident."
                                                    } else {
                                                        "Alert acknowledged because it was linked to an acknowledged incident."
                                                    }),
                                                ),
                                            ]);
                                            if let Err(err) = ctx
                                                .service
                                                .create(
                                                    tl_tbl,
                                                    row,
                                                    &InteractionProps::root(),
                                                    Vec::new(),
                                                )
                                                .await
                                            {
                                                tracing::error!(
                                                    incident_id = %inc_uuid,
                                                    alert_id = %alert_uuid,
                                                    error = %err,
                                                    "Failed bringing newly linked alert along with incident state"
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // A link written as its incident is declared from alerts leaves the incident's side to
        // that incident's one "Declared from N alerts" entry. OneUptime's own writes only.
        let create_by = &on_create.create_by;
        let is_declared_with_incident = create_by.props.is_root
            && create_by.misc_data_props.get(DECLARED_WITH_INCIDENT_KEY) == Some(&json!(true));
        let created_by = id_of(&created, "createdByUserId");
        write_link_entries(
            ctx.service,
            &self.feeds,
            IncidentAlertLinkEntry {
                project_id: &project_id,
                incident_id: &incident_id,
                alert_id: &alert_id,
                is_linked: true,
                user_id: Some(created_by.as_str()),
                props: &create_by.props,
                write_incident_entry: !is_declared_with_incident,
            },
        )
        .await;

        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &columns(&["_id", "projectId", "incidentId", "alertId"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedIncidentAlerts { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_delete.carry_forward.take::<DeletedIncidentAlerts>() else {
            return Ok(());
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let mut touched_incidents: HashSet<(Uuid, Uuid)> = HashSet::new();

        for row in carried.rows {
            if !deleted_set.contains(&id_of(&row, "_id").to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            let incident_id = id_of(&row, "incidentId");
            let alert_id = id_of(&row, "alertId");
            if project_id.is_empty() || incident_id.is_empty() || alert_id.is_empty() {
                continue;
            }
            if let (Ok(p), Ok(i)) = (Uuid::parse_str(&project_id), Uuid::parse_str(&incident_id)) {
                touched_incidents.insert((p, i));
            }
            write_link_entries(
                ctx.service,
                &self.feeds,
                IncidentAlertLinkEntry {
                    project_id: &project_id,
                    incident_id: &incident_id,
                    alert_id: &alert_id,
                    is_linked: false,
                    user_id: None,
                    props: &on_delete.delete_by.props,
                    write_incident_entry: true,
                },
            )
            .await;
        }

        if let Some(pool) = self.postgres.as_ref() {
            for (proj_uuid, inc_uuid) in touched_incidents {
                if let Err(err) = recount_linked_alerts(pool, inc_uuid).await {
                    tracing::error!(incident_id = %inc_uuid, error = %err, "Failed updating Incident.linkedAlertCount on unlink");
                }
                let auto_resolve: bool = sqlx::query_scalar(
                    r#"SELECT COALESCE("resolveIncidentWhenAllLinkedAlertsResolved", FALSE)
                       FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(proj_uuid)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                if auto_resolve {
                    if let Err(err) = maybe_resolve_incident_if_all_linked_alerts_resolved(
                        ctx,
                        pool,
                        proj_uuid,
                        inc_uuid,
                        Utc::now(),
                    )
                    .await
                    {
                        tracing::error!(incident_id = %inc_uuid, error = %err, "Failed checking incident auto-resolve after alert unlink");
                    }
                }
            }
        }
        Ok(())
    }
}

// ============================================================================
// ScheduledMaintenanceTemplate Hooks (`scheduleNextEventAt`, owners, `#14420` F1)
// ============================================================================

pub(super) const TEMPLATE_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "ScheduledMaintenanceTemplateOwnerUser",
    owner_team_table: "ScheduledMaintenanceTemplateOwnerTeam",
    record_column: "scheduledMaintenanceTemplateId",
};

pub(super) struct ScheduledMaintenanceTemplateHooks {
    pub(super) postgres: Option<PgPool>,
}

/// What a template's time zone that is none is refused with (`TIMEZONE_NOT_A_TIME_ZONE`).
const TIMEZONE_NOT_A_TIME_ZONE: &str = "The timezone must be an IANA time zone name, such as \"Europe/Berlin\", \"America/New_York\" or \"UTC\". Events from the template keep the same time of day there all year.";

/// The time zone a write names, spelled as the zones' list spells it; none for nothing at all.
fn written_timezone(written: Option<&Value>) -> Result<Option<String>, DbError> {
    let timezone = to_timezone(written);
    let is_nothing = written.is_none_or(|value| value.is_null() || *value == "");
    if timezone.is_none() && !is_nothing {
        return refuse(TIMEZONE_NOT_A_TIME_ZONE);
    }
    Ok(timezone)
}

pub(super) fn compute_template_next_event_at(
    data: &PgRow,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, DbError> {
    let is_recurring = data.get("isRecurringEvent") == Some(&Value::Bool(true));
    if !is_recurring {
        return Ok(None);
    }
    let Some(first_starts) = data.get("firstEventStartsAt").and_then(moment_of) else {
        return refuse("Start date is required for recurring events.");
    };
    let Some(first_ends) = data.get("firstEventEndsAt").and_then(moment_of) else {
        return refuse("End date is required for recurring events.");
    };
    let Some(first_scheduled) = data.get("firstEventScheduledAt").and_then(moment_of) else {
        return refuse("Scheduled time is required for recurring events.");
    };
    if first_scheduled >= first_starts {
        return refuse("Scheduled time should be less than start date.");
    }
    if first_scheduled >= first_ends {
        return refuse("Scheduled time should be less than end date.");
    }
    if first_starts >= first_ends {
        return refuse("Start date should be less than end date.");
    }
    let Some(interval) = data
        .get("recurringInterval")
        .and_then(RecurringInterval::from_json)
    else {
        return refuse("Recurring interval is required for recurring events.");
    };
    let tz = parse_timezone(data.get("timezone").and_then(Value::as_str));
    let schedule = MaintenanceTemplateSchedule {
        first_event_scheduled_at: first_scheduled,
        first_event_starts_at: first_starts,
        first_event_ends_at: first_ends,
        recurring_interval: interval,
        timezone: tz,
    };
    Ok(Some(schedule.next_event_at(now)))
}

#[async_trait]
impl ModelHooks for ScheduledMaintenanceTemplateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_owners_picked_on_create(
            ctx,
            TEMPLATE_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        // The clock the form showed its creator the times on, when it names none.
        let timezone = match written_timezone(create_by.data.get("timezone"))? {
            Some(timezone) => timezone,
            None => creator_timezone(self.postgres.as_ref(), &create_by.props)
                .await?
                .unwrap_or_else(|| DEFAULT_TIMEZONE.to_string()),
        };
        create_by
            .data
            .insert("timezone".to_string(), json!(timezone));

        if create_by.data.get("isRecurringEvent") == Some(&Value::Bool(true)) {
            let next_at = compute_template_next_event_at(&create_by.data, Utc::now())?;
            create_by.data.insert(
                "scheduleNextEventAt".to_string(),
                next_at
                    .map(|dt| json!(dt.to_rfc3339()))
                    .unwrap_or(Value::Null),
            );
        } else {
            create_by
                .data
                .insert("scheduleNextEventAt".to_string(), Value::Null);
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let template_id = id_of(&created, "_id");
        let project_id = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
            .unwrap_or_default();
        if !template_id.is_empty() && !project_id.is_empty() {
            if let Err(err) = add_owners(
                ctx,
                TEMPLATE_OWNER_PICKS,
                &template_id,
                &project_id,
                &on_create.create_by.misc_data_props,
                &on_create.create_by.props,
                None,
            )
            .await
            {
                tracing::error!(
                    template_id,
                    project_id,
                    error = %err,
                    "Add owners failed in ScheduledMaintenanceTemplateHooks.on_create_success"
                );
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const SCHEDULE_COLS: [&str; 6] = [
            "isRecurringEvent",
            "firstEventScheduledAt",
            "firstEventStartsAt",
            "firstEventEndsAt",
            "recurringInterval",
            "timezone",
        ];
        if update_by.data.contains_key("timezone") {
            let timezone = written_timezone(update_by.data.get("timezone"))?
                .unwrap_or_else(|| DEFAULT_TIMEZONE.to_string());
            update_by
                .data
                .insert("timezone".to_string(), json!(timezone));
        }
        if !SCHEDULE_COLS
            .iter()
            .any(|col| update_by.data.contains_key(*col))
        {
            return Ok(OnUpdate::new(update_by));
        }

        let select = columns(&[
            "_id",
            "isRecurringEvent",
            "firstEventScheduledAt",
            "firstEventStartsAt",
            "firstEventEndsAt",
            "recurringInterval",
            "timezone",
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if let Some(existing) = rows.first() {
            let mut merged = existing.clone();
            for (k, v) in &update_by.data {
                merged.insert(k.clone(), v.clone());
            }
            let next_at = compute_template_next_event_at(&merged, Utc::now())?;
            update_by.data.insert(
                "scheduleNextEventAt".to_string(),
                next_at
                    .map(|dt| json!(dt.to_rfc3339()))
                    .unwrap_or(Value::Null),
            );
        }

        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// ReminderRule Hooks (`#14419` Finding 6)
// ============================================================================

pub(super) struct ReminderRuleHooks {
    pub(super) kind: ReminderRecordKind,
    pub(super) postgres: Option<PgPool>,
}

#[derive(Debug)]
pub(super) struct ReminderRuleProjects {
    pub(super) project_ids: Vec<Uuid>,
}

#[async_trait]
impl ModelHooks for ReminderRuleHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(pool) = self.postgres.as_ref() {
            if let Some(pid) = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
                .and_then(|s| Uuid::parse_str(&s).ok())
            {
                if let Err(err) =
                    refresh_open_records_for_reminder_rule(pool, self.kind, pid, Utc::now()).await
                {
                    tracing::error!(project_id = %pid, error = %err, "Failed refreshing open records after reminder rule create");
                }
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &columns(&["_id", "projectId"]),
            )
            .await?;
        let mut project_ids = Vec::new();
        for row in rows {
            if let Ok(pid) = Uuid::parse_str(&id_of(&row, "projectId")) {
                if !project_ids.contains(&pid) {
                    project_ids.push(pid);
                }
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ReminderRuleProjects { project_ids }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        if let (Some(pool), Some(carried)) = (
            self.postgres.as_ref(),
            on_update.carry_forward.take::<ReminderRuleProjects>(),
        ) {
            let now = Utc::now();
            for pid in carried.project_ids {
                if let Err(err) =
                    refresh_open_records_for_reminder_rule(pool, self.kind, pid, now).await
                {
                    tracing::error!(project_id = %pid, error = %err, "Failed refreshing open records after reminder rule update");
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &columns(&["_id", "projectId"]),
            )
            .await?;
        let mut project_ids = Vec::new();
        for row in rows {
            if let Ok(pid) = Uuid::parse_str(&id_of(&row, "projectId")) {
                if !project_ids.contains(&pid) {
                    project_ids.push(pid);
                }
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ReminderRuleProjects { project_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let (Some(pool), Some(carried)) = (
            self.postgres.as_ref(),
            on_delete.carry_forward.take::<ReminderRuleProjects>(),
        ) {
            let now = Utc::now();
            for pid in carried.project_ids {
                if let Err(err) =
                    refresh_open_records_for_reminder_rule(pool, self.kind, pid, now).await
                {
                    tracing::error!(project_id = %pid, error = %err, "Failed refreshing open records after reminder rule delete");
                }
            }
        }
        Ok(())
    }

    /// The first rule that matches a record decides its reminders, so another order can give
    /// an open record another rule: the next reminder of each is worked out again.
    async fn on_move_in_list_success(
        &self,
        _ctx: HookContext<'_>,
        row: &PgRow,
        _changed_rows: &[MovedRow],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if let Some(pool) = self.postgres.as_ref() {
            if let Some(pid) =
                project_of(row, props.tenant_id.as_deref()).and_then(|s| Uuid::parse_str(&s).ok())
            {
                if let Err(err) =
                    refresh_open_records_for_reminder_rule(pool, self.kind, pid, Utc::now()).await
                {
                    tracing::error!(project_id = %pid, error = %err, "Failed refreshing open records after reminder rule move");
                }
            }
        }
        Ok(())
    }
}

// ============================================================================
// Episode Create Role Assignments (`miscDataProps.episodeRoles`, `#14418` F4)
// ============================================================================

/// Who holds which role on an episode: the role, and the person.
pub(crate) type HeldEpisodeRoles = HashSet<(String, String)>;

/// The roles people hold on an episode already, for a create that goes on after its server
/// stopped.
pub(crate) async fn held_episode_roles(
    ctx: HookContext<'_>,
    episode_id: &str,
) -> Result<HeldEpisodeRoles, DbError> {
    let held = read(
        ctx,
        "IncidentEpisodeRoleMember",
        object([("incidentEpisodeId", json!(episode_id))]),
        &["incidentRoleId", "userId"],
        None,
    )
    .await?;
    let id = |row: &PgRow, column: &str| id_of(row, column).to_ascii_lowercase();
    Ok(held
        .iter()
        .map(|row| (id(row, "incidentRoleId"), id(row, "userId")))
        .collect())
}

/// Creates `IncidentEpisodeRoleMember` rows from `miscDataProps.episodeRoles` (or defaults
/// primary roles to the creator when none were picked) on `IncidentEpisode` create, but for the
/// roles that are `held` already.
pub(crate) async fn add_incident_episode_roles_on_create(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    (project_id, episode_id): (&str, &str),
    misc: &Map<String, Value>,
    props: &InteractionProps,
    held: &HeldEpisodeRoles,
) {
    let Ok(role_member_table) = table("IncidentEpisodeRoleMember") else {
        return;
    };
    let root = InteractionProps::root();
    let mut assigned_role_ids: HashSet<String> =
        held.iter().map(|(role_id, _)| role_id.clone()).collect();

    if let Some(Value::Array(items)) = misc.get("episodeRoles") {
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let role_id = obj
                .get("roleId")
                .or_else(|| obj.get("incidentRoleId"))
                .and_then(read_id);
            let Some(role_id) = role_id else {
                continue;
            };
            let mut user_ids: Vec<String> = Vec::new();
            if let Some(uid) = obj.get("userId").and_then(read_id) {
                user_ids.push(uid);
            }
            if let Some(Value::Array(uids)) = obj.get("userIds") {
                for u in uids {
                    if let Some(uid) = read_id(u) {
                        if !user_ids.contains(&uid) {
                            user_ids.push(uid);
                        }
                    }
                }
            }
            for uid in user_ids {
                if held.contains(&(role_id.to_ascii_lowercase(), uid.to_ascii_lowercase())) {
                    continue;
                }
                if !is_project_member(ctx, project_id, &uid)
                    .await
                    .unwrap_or(false)
                {
                    continue;
                }
                let row = object([
                    ("projectId", json!(project_id)),
                    ("incidentEpisodeId", json!(episode_id)),
                    ("incidentRoleId", json!(&role_id)),
                    ("userId", json!(&uid)),
                ]);
                match ctx
                    .service
                    .create(role_member_table, row, &root, Vec::new())
                    .await
                {
                    Ok(_) => {
                        assigned_role_ids.insert(role_id.to_ascii_lowercase());
                    }
                    Err(err) => {
                        tracing::warn!(
                            episode_id,
                            role_id,
                            user_id = uid,
                            error = %err,
                            "Failed creating IncidentEpisodeRoleMember from miscDataProps.episodeRoles"
                        );
                    }
                }
            }
        }
    }

    // Default any unassigned primary roles to the person creating the episode.
    if let (Some(pool), Some(creator_uid), Ok(proj_uuid)) = (
        pool,
        props.user_id.as_deref().filter(|s| !s.is_empty()),
        Uuid::parse_str(project_id),
    ) {
        if is_project_member(ctx, project_id, creator_uid)
            .await
            .unwrap_or(false)
        {
            if let Ok(primary_roles) = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "_id"
                   FROM "IncidentRole"
                   WHERE "projectId" = $1
                     AND "isPrimaryRole" = TRUE
                     AND "deletedAt" IS NULL
                     AND COALESCE("isArchived", FALSE) = FALSE"#,
            )
            .bind(proj_uuid)
            .fetch_all(pool)
            .await
            {
                for role_uuid in primary_roles {
                    let role_str = role_uuid.to_string();
                    if assigned_role_ids.contains(&role_str.to_ascii_lowercase()) {
                        continue;
                    }
                    let row = object([
                        ("projectId", json!(project_id)),
                        ("incidentEpisodeId", json!(episode_id)),
                        ("incidentRoleId", json!(&role_str)),
                        ("userId", json!(creator_uid)),
                    ]);
                    if let Err(err) = ctx
                        .service
                        .create(role_member_table, row, &root, Vec::new())
                        .await
                    {
                        tracing::warn!(
                            episode_id,
                            role_id = %role_uuid,
                            user_id = creator_uid,
                            error = %err,
                            "Failed defaulting primary episode role to creator"
                        );
                    }
                }
            }
        }
    }
}

/// Helper reading `startsAt` from a created timeline row or falling back to `Utc::now()`.
pub(crate) fn created_starts_at(created: &PgRow) -> DateTime<Utc> {
    created
        .get("startsAt")
        .and_then(moment_of)
        .unwrap_or_else(Utc::now)
}

/// Checks whether a newly created `ScheduledMaintenance` event's `startsAt` &
/// `sendSubscriberNotificationsOnBeforeTheEvent` should populate
/// `nextSubscriberNotificationBeforeTheEventAt` (helper used by `feeds.rs`).
pub(crate) fn compute_next_subscriber_reminder_for_maintenance(
    data: &PgRow,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let starts_at = data.get("startsAt").and_then(moment_of)?;
    crate::maintenance_schedule::next_subscriber_notification_before_event(
        starts_at,
        data.get("sendSubscriberNotificationsOnBeforeTheEvent"),
        now,
    )
}

/// Checks if an update payload passed `sendSubscriberNotificationsOnBeforeTheEvent` or `startsAt`
/// that needs `nextSubscriberNotificationBeforeTheEventAt` recomputed.
///
/// Pins the update to the matched rows (`find_rows_and_hold_update_to_them`, `A4-T2-09`) and
/// writes the derived `serverOwned: Always` column via `update_by.server_set_columns` instead of
/// `update_by.data` (`A4-T2-01`) so non-root edits pass RBAC column checks.
pub(crate) async fn resolve_maintenance_subscriber_reminder_on_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if !update_by.data.contains_key("startsAt")
        && !update_by
            .data
            .contains_key("sendSubscriberNotificationsOnBeforeTheEvent")
    {
        return Ok(());
    }
    let select = columns(&[
        "_id",
        "startsAt",
        "sendSubscriberNotificationsOnBeforeTheEvent",
    ]);
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let Some(existing) = rows.first() else {
        return Ok(());
    };
    let mut merged = existing.clone();
    for (k, v) in &update_by.data {
        merged.insert(k.clone(), v.clone());
    }
    let next = compute_next_subscriber_reminder_for_maintenance(&merged, Utc::now());
    update_by.server_set_columns.insert(
        "nextSubscriberNotificationBeforeTheEventAt".to_string(),
        next.map(|dt| json!(dt.to_rfc3339())).unwrap_or(Value::Null),
    );
    // Keep unused helper import cleanly utilized.
    let _ = is_set(&merged, "startsAt");
    Ok(())
}
