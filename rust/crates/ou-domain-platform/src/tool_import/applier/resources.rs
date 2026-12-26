//! Per-resource creation routines for [`super::ApplyRun`].

use super::*;

impl ApplyRun<'_> {
    pub(super) async fn create_service(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let Some(source) = self
            .input
            .snapshot
            .services
            .iter()
            .find(|service| service.source_id == item.source_id)
            .cloned()
        else {
            return Err(ItemError::Failed(format!(
                "{} is no longer in what was read.",
                item.name
            )));
        };
        let mut notes = Vec::new();
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        if let Some(description) = &source.description {
            data.insert("description".into(), json!(description));
        }
        let (service_id, record) = match self.unfinished_record(item) {
            Some(record) => (record.record_id, record.id),
            None => {
                let (service_id, _) = self.create_record("Service", data, Map::new()).await?;
                let record = self.remember(item, &service_id, false, None, None).await?;
                (service_id, record)
            }
        };
        let owners = ("ServiceOwnerTeam", "serviceId");
        let is_whole = self
            .add_owner_teams(
                owners,
                &service_id,
                &source.owner_team_source_ids,
                &mut notes,
            )
            .await?;
        if is_whole {
            self.complete(&record).await?;
        }
        self.resolve(
            item.kind,
            &item.source_id,
            std::slice::from_ref(&service_id),
        );
        self.report(
            item,
            ToolImportOutcome::Created,
            vec![service_id],
            None,
            None,
            notes,
        );
        Ok(())
    }

    // ---- Incident settings.

    pub(super) async fn create_severity(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_severities, item, |severity| {
            &severity.source_id
        })?;
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("color".into(), json!(severity_color(source.order)));
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        let (id, _) = self
            .create_record("IncidentSeverity", data, Map::new())
            .await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    pub(super) async fn create_incident_state(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_states, item, |state| {
            &state.source_id
        })?;
        // With no order of its own, a new state goes just above the resolved one.
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("color".into(), json!(pick_color_for_name(&source.name)));
        data.insert("isCreatedState".into(), json!(false));
        data.insert("isAcknowledgedState".into(), json!(false));
        data.insert("isResolvedState".into(), json!(false));
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        let (id, _) = self
            .create_record("IncidentState", data, Map::new())
            .await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    pub(super) async fn create_incident_role(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_roles, item, |role| {
            &role.source_id
        })?;
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("color".into(), json!(pick_color_for_name(&source.name)));
        // Whether a role is the primary one, and whether it may be deleted, are OneUptime's
        // to set, never a create's: a role made here is neither primary nor kept from
        // deletion, as every role a person adds starts.
        data.insert("canAssignMultipleUsers".into(), json!(false));
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        let (id, _) = self.create_record("IncidentRole", data, Map::new()).await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    pub(super) async fn create_custom_field(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_custom_fields, item, |field| {
            &field.source_id
        })?;
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert(
            "customFieldType".into(),
            json!(source.field_type.clone().unwrap_or_default()),
        );
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        if !source.options.is_empty() {
            data.insert(
                "dropdownOptions".into(),
                json!(serialize_dropdown_options(&source.options)),
            );
        }
        let (id, _) = self
            .create_record("IncidentCustomField", data, Map::new())
            .await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    // ---- Monitors.

    /// `getMonitorDefaults`: the project's statuses and severities a new
    /// monitor's criteria use, picked as the Create Monitor form picks them -
    /// the first operational and the first offline status by priority, the
    /// most severe incident and alert severity, and the next alert severity
    /// for expiry warnings. Read once, as OneUptime, for the first monitor.
    pub(super) async fn monitor_defaults(&mut self) -> Result<MonitorDefaults, ItemError> {
        if let Some(defaults) = &self.monitor_defaults {
            return Ok(defaults.clone());
        }
        let project = uuid(&self.input.project_id)?;
        let statuses = sqlx::query(
            r#"SELECT "_id"::text AS id, COALESCE("isOperationalState", false) AS is_online,
                      COALESCE("isOfflineState", false) AS is_offline
                 FROM "MonitorStatus"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                ORDER BY "priority" ASC NULLS LAST, "_id" ASC"#,
        )
        .bind(project)
        .fetch_all(self.input.pool)
        .await
        .map_err(|error| database_error(&error))?;
        let first_status = |flag: &str| {
            statuses
                .iter()
                .find(|row| row.try_get::<bool, _>(flag).unwrap_or(false))
                .and_then(|row| row.try_get::<Option<String>, _>("id").ok().flatten())
        };
        let ranked = |table: &str| {
            format!(
                r#"SELECT "_id"::text FROM "{table}"
                    WHERE "projectId" = $1 AND "deletedAt" IS NULL
                    ORDER BY "order" ASC NULLS LAST, "_id" ASC"#
            )
        };
        let incident_severities: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(ranked("IncidentSeverity")))
                .bind(project)
                .fetch_all(self.input.pool)
                .await
                .map_err(|error| database_error(&error))?;
        let alert_severities: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(ranked("AlertSeverity")))
                .bind(project)
                .fetch_all(self.input.pool)
                .await
                .map_err(|error| database_error(&error))?;
        let (Some(online), Some(offline), Some(incident), Some(alert)) = (
            first_status("is_online"),
            first_status("is_offline"),
            incident_severities.first(),
            alert_severities.first(),
        ) else {
            return Err(ItemError::Failed(
                "The project needs an operational and an offline monitor status, an incident severity and an alert severity before monitors can be made.".to_string(),
            ));
        };
        let defaults = MonitorDefaults {
            online_monitor_status_id: online,
            offline_monitor_status_id: offline,
            incident_severity_id: incident.clone(),
            alert_severity_id: alert.clone(),
            // `MonitorRecommendationSeverityMapper`: Warning is the next most severe.
            warning_alert_severity_id: Some(alert_severities.get(1).unwrap_or(alert).clone()),
        };
        self.monitor_defaults = Some(defaults.clone());
        Ok(defaults)
    }

    pub(super) async fn create_monitor(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.monitors, item, |monitor| {
            &monitor.source_id
        })?;
        let defaults = self.monitor_defaults().await?;
        let built = build_monitor(&source, &defaults).map_err(ItemError::Failed)?;
        let mut data = self.base();
        data.insert("monitorType".into(), json!(built.monitor_type));
        if let Some(description) = source.description.clone().filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        if let Some(steps) = built.monitor_steps {
            data.insert("monitorSteps".into(), steps);
        }
        if let Some(interval) = built.monitoring_interval {
            data.insert("monitoringInterval".into(), json!(interval));
        }
        // Paused in the tool: it comes over paused, to be turned on by hand.
        if source.is_paused {
            data.insert("disableActiveMonitoring".into(), json!(true));
        }
        // No probes are named: it gets the project's default ones, as the form
        // does. Its name is the other tool's, which may hold one name twice: in
        // a project that requires unique names it is numbered, not refused -
        // by the create, as `getNumbersTakenNameData` asks, so the report says
        // nothing of it. One import, one report: its owners are sent no
        // "created" message for it (`markMonitorAnnounced`).
        let mut server_set = Map::new();
        server_set.insert("isOwnerNotifiedOfResourceCreation".into(), json!(true));
        let (monitor_id, _) = self
            .create_named_as("Monitor", &source.name, data, server_set, &mut Vec::new())
            .await?;
        self.mark_owner_users_told("MonitorOwnerUser", "monitorId", &monitor_id)
            .await?;
        self.finish_simple(item, &monitor_id, Vec::new()).await
    }

    pub(super) fn monitor_name(&self, monitor_id: &str) -> Option<String> {
        self.input
            .snapshot
            .monitors
            .iter()
            .find(|monitor| monitor.source_id == monitor_id)
            .map(|monitor| monitor.name.clone())
            .filter(|name| !name.is_empty())
    }

    // ---- Status pages.

    pub(super) async fn create_status_page(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.status_pages, item, |page| {
            &page.source_id
        })?;
        let mut notes = Vec::new();
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("isPublicStatusPage".into(), json!(source.is_public));
        if let Some(description) = source.description.clone().filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        if let Some(title) = source.page_title.as_deref().filter(|text| !text.is_empty()) {
            let title: String = title.chars().take(TOOL_IMPORT_MAX_NAME_LENGTH).collect();
            data.insert("pageTitle".into(), json!(title));
        }
        if let Some(text) = source
            .page_description
            .clone()
            .filter(|text| !text.is_empty())
        {
            data.insert("pageDescription".into(), json!(text));
        }
        // The days of uptime the page shows, up to the 90 a status page can.
        if let Some(days) = source.history_days.filter(|days| *days > 0.0) {
            #[allow(clippy::cast_possible_truncation)]
            let days = days.round().clamp(1.0, MAX_STATUS_PAGE_UPTIME_HISTORY_DAYS) as i64;
            data.insert("showUptimeHistoryInDays".into(), json!(days));
        }
        if let Some(allows) = source.allows_email_subscribers {
            data.insert("enableEmailSubscribers".into(), json!(allows));
        }
        // Only on a plan that has it; the preview said so otherwise.
        if source.allows_subscribers_to_choose_resources == Some(true)
            && self.input.can_let_subscribers_choose_resources
        {
            data.insert("allowSubscribersToChooseResources".into(), json!(true));
        }
        if let Some(hidden) = source.is_hidden_from_search_engines {
            data.insert("enableSearchEngineIndexing".into(), json!(!hidden));
        }
        // Its uptime bars graded by how long each day was down, as a page made
        // in the dashboard starts - not a whole day in the Offline colour for a
        // minute of it.
        let mut misc = Map::new();
        misc.insert(ADD_RECOMMENDED_BAR_COLOR_RULES.into(), json!(true));
        let mut server_set = Map::new();
        server_set.insert("isOwnerNotifiedOfResourceCreation".into(), json!(true));
        let (page_id, _) = self
            .create_record_as("StatusPage", data, misc, server_set)
            .await?;
        let record = self.remember(item, &page_id, false, None, None).await?;
        self.mark_owner_users_told("StatusPageOwnerUser", "statusPageId", &page_id)
            .await?;
        // The page's groups, in its order - when they may be made.
        let mut group_ids: HashMap<String, String> = HashMap::new();
        if self.input.can_create_status_page_groups {
            for (index, group) in source.groups.iter().enumerate() {
                let mut part = self.base();
                part.insert("statusPageId".into(), json!(page_id));
                let name: String = group
                    .name
                    .chars()
                    .take(TOOL_IMPORT_MAX_NAME_LENGTH)
                    .collect();
                part.insert("name".into(), json!(name));
                part.insert("order".into(), json!(index + 1));
                if let Some(description) = group.description.clone().filter(|text| !text.is_empty())
                {
                    part.insert("description".into(), json!(description));
                }
                if let Some(id) = self
                    .add_part(&mut notes, &group.name, "StatusPageGroup", part)
                    .await
                {
                    group_ids.insert(group.key.clone(), id);
                }
            }
        }
        // The monitors it shows, in its order, each in its group.
        let mut resource_ids: HashMap<String, String> = HashMap::new();
        let mut order = 1;
        for resource in &source.resources {
            let monitor_ids = self.resolved_ids(Kind::Monitor, &resource.monitor_source_id);
            let Some(monitor_id) = monitor_ids.first() else {
                notes.push(note_with(
                    NoteCode::StatusPageMonitorLeftOut,
                    [(
                        "name",
                        NoteValue::from(
                            self.monitor_name(&resource.monitor_source_id)
                                .unwrap_or_else(|| resource.display_name.clone()),
                        ),
                    )],
                ));
                continue;
            };
            let mut part = self.base();
            part.insert("statusPageId".into(), json!(page_id));
            part.insert("monitorId".into(), json!(monitor_id));
            let name: String = resource
                .display_name
                .chars()
                .take(TOOL_IMPORT_MAX_NAME_LENGTH)
                .collect();
            part.insert("displayName".into(), json!(name));
            part.insert("order".into(), json!(order));
            order += 1;
            part.insert("showCurrentStatus".into(), json!(true));
            part.insert(
                "showUptimePercent".into(),
                json!(resource.show_uptime_percent),
            );
            part.insert(
                "showStatusHistoryChart".into(),
                json!(resource.show_status_history_chart),
            );
            if let Some(description) = resource
                .display_description
                .clone()
                .filter(|text| !text.is_empty())
            {
                part.insert("displayDescription".into(), json!(description));
            }
            if let Some(group_id) = resource
                .group_key
                .as_ref()
                .and_then(|key| group_ids.get(key))
            {
                part.insert("statusPageGroupId".into(), json!(group_id));
            }
            if let Some(id) = self
                .add_part(
                    &mut notes,
                    &resource.display_name,
                    "StatusPageResource",
                    part,
                )
                .await
            {
                resource_ids.insert(resource.key.clone(), id);
            }
        }
        self.status_page_resource_ids
            .insert(source.source_id.clone(), resource_ids);
        self.complete(&record).await?;
        self.resolve(item.kind, &item.source_id, std::slice::from_ref(&page_id));
        self.report(
            item,
            ToolImportOutcome::Created,
            vec![page_id],
            None,
            None,
            notes,
        );
        Ok(())
    }

    // ---- Status page subscribers.

    /// Someone who gets a status page's updates by email: subscribed to the
    /// page the import made (or matched), confirmed - they confirmed in the
    /// other tool - and sent nothing now. Only with the person's word that
    /// they may move them.
    pub(super) async fn create_subscriber(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        if !self.input.subscribers_consent {
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::SubscriberNotConsented)),
                None,
                Vec::new(),
            );
            return Ok(());
        }
        let source = source_of(
            &self.input.snapshot.status_page_subscribers,
            item,
            |subscriber| &subscriber.source_id,
        )?;
        let page_ids = self.resolved_ids(Kind::StatusPage, &source.status_page_source_id);
        let Some(page_id) = page_ids.first() else {
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::SubscriberPageLeftOut)),
                None,
                Vec::new(),
            );
            return Ok(());
        };
        // `new Email(...)`: trimmed, lowercased, and refused when it is not one.
        let email = source.email.trim().to_lowercase();
        if !is_valid_email_address(&email) {
            return Err(ItemError::Failed(format!(
                "Email {} is not in valid format.",
                refused_value(&email)
            )));
        }
        let mut notes = Vec::new();
        let mut data = self.base();
        data.insert("statusPageId".into(), json!(page_id));
        data.insert("subscriberEmail".into(), json!(email));
        data.insert("isSubscriptionConfirmed".into(), json!(true));
        data.insert("sendYouHaveSubscribedMessage".into(), json!(false));
        data.insert("isSubscribedToAllEventTypes".into(), json!(true));
        // The parts of the page they follow, when every one of them came over
        // on the page this import made; otherwise the whole page, and a note.
        let followed: Vec<String> = self
            .status_page_resource_ids
            .get(&source.status_page_source_id)
            .map(|ids| {
                source
                    .resource_keys
                    .iter()
                    .filter_map(|key| ids.get(key).cloned())
                    .collect()
            })
            .unwrap_or_default();
        if !source.resource_keys.is_empty() && followed.len() == source.resource_keys.len() {
            data.insert("isSubscribedToAllResources".into(), json!(false));
            data.insert(
                "statusPageResources".into(),
                Value::Array(followed.iter().map(|id| json!({ "_id": id })).collect()),
            );
        } else {
            data.insert("isSubscribedToAllResources".into(), json!(true));
            if !source.resource_keys.is_empty() {
                notes.push(note(NoteCode::SubscriberFollowsWholePage));
            }
        }
        let (subscriber_id, _) = self
            .create_record("StatusPageSubscriber", data, Map::new())
            .await?;
        self.finish_simple(item, &subscriber_id, notes).await
    }

    /// A schedule, as the schedules its rotations are split into. What an
    /// earlier import could not finish gets what it lacks: layers, people on
    /// them, owners, and the schedules that were not made.
    pub(super) async fn create_schedule(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.schedules, item, |schedule| {
            &schedule.source_id
        })?;
        let mut notes = Vec::new();
        let timezone =
            resolve_imported_timezone(&source.timezone).unwrap_or_else(|| "UTC".to_string());
        let groups = if source.rotations.is_empty() {
            vec![Vec::new()]
        } else {
            group_rotations_into_schedules(&source.rotations)
        };
        let made = self.schedules_made_before(item, &source).await?;
        let numbered: Vec<(usize, SchedulePart)> = made
            .iter()
            .map(|made| (group_index(&made.record.source_id), made.part.clone()))
            .collect();
        let of_groups = made_for_groups(&groups, &numbered);
        let mut is_first = true;
        let mut left_out_people: Vec<String> = Vec::new();
        for (index, group) in groups.iter().enumerate() {
            let before = of_groups.get(index).copied().flatten();
            let before = before.and_then(|index| made.get(index));
            // One that is whole stays as it is, and so does the choice of whoever
            // deleted one, unless the preview says that it is created again.
            if before.is_some_and(|before| {
                if before.still_exists {
                    before.record.is_complete
                } else {
                    item.existing_record_id.is_some()
                }
            }) {
                continue;
            }
            let (schedule_id, record, layers) = match before {
                Some(before) if before.still_exists => (
                    before.record.record_id.clone(),
                    before.record.id.clone(),
                    before.layers.clone(),
                ),
                _ => {
                    if let Some(deleted) = before {
                        self.forget(&deleted.record).await?;
                    }
                    let name = group_schedule_name(
                        &source.name,
                        index,
                        group,
                        &groups,
                        TOOL_IMPORT_MAX_NAME_LENGTH,
                    );
                    let (schedule_id, record) = self
                        .create_empty_schedule(item, &source, &name, &timezone, &mut notes)
                        .await?;
                    (schedule_id, record, Vec::new())
                }
            };
            self.schedule_parts.insert(
                schedule_id.clone(),
                SchedulePart {
                    known_by: schedule_id.clone(),
                    rotation_keys: group.iter().map(|rotation| rotation.key.clone()).collect(),
                    layer_count: group.len(),
                },
            );
            let mut is_whole = self
                .add_layers(
                    (&schedule_id, &timezone),
                    group,
                    layers,
                    &mut notes,
                    &mut left_out_people,
                )
                .await?;
            let owners = (
                "OnCallDutyPolicyScheduleOwnerTeam",
                "onCallDutyPolicyScheduleId",
            );
            let mut owner_notes = Vec::new();
            is_whole &= self
                .add_owner_teams(
                    owners,
                    &schedule_id,
                    &source.owner_team_source_ids,
                    &mut owner_notes,
                )
                .await?;
            // Each of the schedules has the same owners: what is to say of them is said once.
            if std::mem::take(&mut is_first) {
                notes.extend(owner_notes);
            }
            if is_whole {
                self.complete(&record).await?;
            }
        }
        for person_id in &left_out_people {
            notes.push(self.person_left_out(person_id));
        }
        let schedule_ids = self.there_is_of(item);
        self.resolve(item.kind, &item.source_id, &schedule_ids);
        self.unfinished_schedules.remove(&item.source_id);
        self.report(
            item,
            ToolImportOutcome::Created,
            schedule_ids,
            None,
            None,
            notes,
        );
        Ok(())
    }

    /// One of the schedules that `item` becomes, without its layers: its id and
    /// its record's.
    async fn create_empty_schedule(
        &mut self,
        item: &ToolImportPlanItem,
        source: &ImportedSchedule,
        name: &str,
        timezone: &str,
        notes: &mut Vec<ToolImportNote>,
    ) -> Result<(String, String), ItemError> {
        let mut data = self.base();
        data.insert("timezone".into(), json!(timezone));
        if let Some(description) = &source.description {
            data.insert("description".into(), json!(description));
        }
        let (schedule_id, made_name) = self
            .create_named("OnCallDutyPolicySchedule", name, data, notes)
            .await?;
        let source_id = group_source_id(&source.source_id, self.free_group_index(item));
        let record = self
            .remember(item, &schedule_id, false, Some(source_id), Some(&made_name))
            .await?;
        Ok((schedule_id, record))
    }

    /// Gives a schedule (its id and its time zone) the layers of `group` that
    /// it does not have, and the layers it has (`there`) the people they lack;
    /// whether it has then all that could come over.
    async fn add_layers(
        &self,
        schedule: (&str, &str),
        group: &[ImportedRotation],
        there: Vec<ListRow>,
        notes: &mut Vec<ToolImportNote>,
        left_out_people: &mut Vec<String>,
    ) -> Result<bool, ItemError> {
        const LAYER: &str = "OnCallDutyPolicyScheduleLayer";
        const PERSON: &str = "OnCallDutyPolicyScheduleLayerUser";
        let (schedule_id, timezone) = schedule;
        let names: Vec<String> = group
            .iter()
            .map(|rotation| rotation.name.trim().to_string())
            .collect();
        let mut layers = ListInOrder::new(there, &names);
        let mut is_whole = true;
        for (index, rotation) in group.iter().enumerate() {
            let mut user_ids: Vec<String> = Vec::new();
            for person_id in &rotation.participant_source_ids {
                if let Some(user_id) = self.resolved_ids(Kind::Person, person_id).first() {
                    user_ids.push(user_id.clone());
                    continue;
                }
                is_whole &= !self.has_failed(Kind::Person, person_id);
                if !left_out_people.contains(person_id) {
                    left_out_people.push(person_id.clone());
                }
            }
            let (layer_id, people) = if let Some(layer_id) = layers.row_of(index).cloned() {
                let layer = ("onCallDutyPolicyScheduleLayerId", layer_id.as_str());
                let people = self.read_list(PERSON, layer, "userId").await?;
                (layer_id, people)
            } else if user_ids.is_empty() {
                notes.push(note_with(
                    NoteCode::RotationNobody,
                    [("rotation", NoteValue::from(&rotation.name))],
                ));
                continue;
            } else {
                let order = self.make_room(LAYER, &mut layers, index).await?;
                let mut layer =
                    layer_columns(rotation, &rotation.name, order, timezone, self.input.now);
                layer.insert("projectId".into(), json!(self.input.project_id));
                layer.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                let (layer_id, _) = self.create_record(LAYER, layer, Map::new()).await?;
                layers.add(index, &layer_id, order);
                (layer_id, Vec::new())
            };
            let mut people = ListInOrder::new(people, &user_ids);
            for (turn, user_id) in user_ids.iter().enumerate() {
                if people.row_of(turn).is_some() {
                    continue;
                }
                let order = self.make_room(PERSON, &mut people, turn).await?;
                let mut person = self.base();
                person.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                person.insert("onCallDutyPolicyScheduleLayerId".into(), json!(layer_id));
                person.insert("userId".into(), json!(user_id));
                person.insert("order".into(), json!(order));
                let (row_id, _) = self.create_record(PERSON, person, Map::new()).await?;
                people.add(turn, &row_id, order);
            }
        }
        Ok(is_whole)
    }

    /// An on-call policy with its levels. One that an earlier import could not
    /// finish gets the levels, the people and the owners it lacks; one that is
    /// whole gets the schedules that were unfinished then, and stays as it is
    /// otherwise.
    pub(super) async fn create_policy(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.policies, item, |policy| {
            &policy.source_id
        })?;
        let levels = self.resolve_levels(&source).await?;
        let mut notes = Vec::new();
        if !levels.iter().any(pages_someone) {
            for level in &levels {
                notes.extend(level.notes.iter().cloned());
            }
            self.report(
                item,
                ToolImportOutcome::Skipped,
                self.there_is_of(item),
                Some(note(NoteCode::NothingToPage)),
                None,
                notes,
            );
            return Ok(());
        }
        let before = self.unfinished_record(item);
        let rules = match &before {
            Some(before) => self.read_rules(&before.record_id).await?,
            None => Vec::new(),
        };
        let only_schedules = before
            .as_ref()
            .filter(|before| before.is_complete)
            .map(|_| self.schedules_gone_on_with());
        let set = PolicyLevels {
            of_levels: rules_of_levels(&levels, &rules),
            is_repeated: source.repeat_times > 0,
            levels,
            rules,
            only_schedules,
        };
        let waits = set.waits(self.input.is_limited_to_one_level_per_policy);
        let mut item = item.clone();
        if set.only_schedules.is_none() {
            // The preview did not know who would not be ticked.
            note_first_wait(
                &mut item.notes,
                noted_first_wait(&source.notes) + waits.before_first,
            );
        }
        let (policy_id, announced) = match &before {
            Some(before) => (before.record_id.clone(), None),
            None => {
                let policy_id = self.create_empty_policy(&source, &mut notes).await?;
                let announced = WorkspaceRecord::new(
                    &self.input.project_id,
                    WorkspaceEventType::OnCallDutyPolicy,
                    &policy_id,
                );
                (policy_id, Some(announced))
            }
        };
        let setup: Result<(), ItemError> = async {
            let record = match before {
                Some(before) => before.id,
                None => self.remember(&item, &policy_id, false, None, None).await?,
            };
            let mut is_whole = self
                .add_levels(&policy_id, &set, &waits, &mut notes)
                .await?;
            if set.only_schedules.is_none() {
                let owners = ("OnCallDutyPolicyOwnerTeam", "onCallDutyPolicyId");
                is_whole &= self
                    .add_owner_teams(
                        owners,
                        &policy_id,
                        &source.owner_team_source_ids,
                        &mut notes,
                    )
                    .await?;
            }
            if is_whole {
                self.complete(&record).await?;
            }
            Ok(())
        }
        .await;
        if let Some(announced) = &announced {
            record_follow_up::let_go(self.input.service.primary_pool(), announced, false).await;
        }
        setup?;
        self.resolve(item.kind, &item.source_id, std::slice::from_ref(&policy_id));
        self.report(
            &item,
            ToolImportOutcome::Created,
            vec![policy_id],
            None,
            None,
            notes,
        );
        Ok(())
    }

    /// Whom each level of a policy pages of those who come over.
    async fn resolve_levels(
        &self,
        source: &ImportedPolicy,
    ) -> Result<Vec<ResolvedLevel>, ItemError> {
        let schedule_parts = self.read_schedule_parts(source).await?;
        Ok(source
            .levels
            .iter()
            .take(TOOL_IMPORT_MAX_LEVELS_PER_POLICY)
            .enumerate()
            .map(|(index, level)| {
                let mut notes = Vec::new();
                let user_ids =
                    self.resolve_targets(Kind::Person, &level.person_source_ids, &mut notes);
                let team_ids = self.resolve_targets(Kind::Team, &level.team_source_ids, &mut notes);
                let schedule_ids = self.resolve_schedules(level, &schedule_parts, &mut notes);
                ResolvedLevel {
                    level: level.clone(),
                    position: index + 1,
                    notes,
                    user_ids,
                    team_ids,
                    schedule_ids,
                }
            })
            .collect())
    }

    /// The schedules that an earlier import could not finish and that this one
    /// goes on with, by their ids in the project.
    fn schedules_gone_on_with(&self) -> HashSet<String> {
        (self.input.plan.items.iter())
            .filter(|item| {
                item.kind == Kind::OnCallSchedule
                    && item.action == ToolImportAction::Create
                    && ids_there(item).next().is_some()
            })
            .flat_map(|item| self.resolved_ids(item.kind, &item.source_id))
            .collect()
    }

    /// The policy without its levels. Its "On-Call Policy Created" announcement
    /// is held until the owner teams are in (`CreatedNotificationHold`, as the
    /// `Caller`, #14706), so workspace notification rules matching on owner teams
    /// see them; the owner rows are written told, as Node's.
    async fn create_empty_policy(
        &self,
        source: &ImportedPolicy,
        notes: &mut Vec<ToolImportNote>,
    ) -> Result<String, DbError> {
        let mut data = self.base();
        data.insert(
            "repeatPolicyIfNoOneAcknowledges".into(),
            json!(source.repeat_times > 0),
        );
        data.insert(
            "repeatPolicyIfNoOneAcknowledgesNoOfTimes".into(),
            json!(source.repeat_times.max(0)),
        );
        if let Some(description) = &source.description {
            data.insert("description".into(), json!(description));
        }
        let (policy_id, _) = self
            .create_named_with_hold(
                "OnCallDutyPolicy",
                &source.name,
                data,
                Map::new(),
                true,
                notes,
            )
            .await?;
        Ok(policy_id)
    }

    /// Gives a policy a rule for each of its levels that has none, and the rules
    /// it has whom they lack; whether it has then all that could come over.
    async fn add_levels(
        &self,
        policy_id: &str,
        set: &PolicyLevels,
        waits: &StepWaits,
        notes: &mut Vec<ToolImportNote>,
    ) -> Result<bool, ItemError> {
        const RULE: &str = "OnCallDutyPolicyEscalationRule";
        let is_one_level = self.input.is_limited_to_one_level_per_policy;
        let mut list = ListInOrder::of_rules(&set.rules, &set.of_levels);
        let mut is_whole = true;
        for (index, level) in set.levels.iter().enumerate() {
            let wait = waits.of_steps.get(index).copied().flatten();
            // On the Free plan the first level that pages somebody is the only one.
            if is_one_level && !set.is_first_of(index, waits) {
                continue;
            }
            if set.only_schedules.is_none() {
                is_whole &= !self.lacks_what_failed(&level.level);
                for said in &level.notes {
                    if !notes.contains(said) {
                        notes.push(said.clone());
                    }
                }
            }
            let Some(minutes) = wait.map(whole_minutes) else {
                if set.only_schedules.is_none() {
                    notes.push(note_with(
                        NoteCode::PolicyLevelLeftOut,
                        [("level", NoteValue::from(level.position))],
                    ));
                }
                continue;
            };
            if let Some(rule) = set.rule_of(index) {
                self.add_to_rule(policy_id, rule, level, set.only_schedules.as_ref())
                    .await?;
                if rule.minutes != Some(minutes) && set.waits_as_imported(index, rule) {
                    self.change(RULE, &rule.id, "escalateAfterInMinutes", json!(minutes))
                        .await?;
                }
                continue;
            }
            let order = self.make_room(RULE, &mut list, index).await?;
            let mut rule = self.base();
            rule.insert("onCallDutyPolicyId".into(), json!(policy_id));
            rule.insert("escalateAfterInMinutes".into(), json!(minutes));
            rule.insert("order".into(), json!(order));
            let mut misc = Map::new();
            misc.insert("users".into(), json!(level.user_ids));
            misc.insert("teams".into(), json!(level.team_ids));
            misc.insert("onCallSchedules".into(), json!(level.schedule_ids));
            let (rule_id, _) = self.create_record(RULE, rule, misc).await?;
            list.add(index, &rule_id, order);
        }
        Ok(is_whole)
    }

    /// Whether a level names somebody of whom this import could make nothing.
    fn lacks_what_failed(&self, level: &ImportedPolicyLevel) -> bool {
        let has_failed =
            |kind: Kind, ids: &[String]| ids.iter().any(|id| self.has_failed(kind, id));
        has_failed(Kind::Person, &level.person_source_ids)
            || has_failed(Kind::Team, &level.team_source_ids)
            || has_failed(Kind::OnCallSchedule, &level.schedule_source_ids)
    }

    /// Has a rule page those of its level whom it does not page yet: all of
    /// them, or `only` these schedules.
    async fn add_to_rule(
        &self,
        policy_id: &str,
        rule: &ExistingRule,
        level: &ResolvedLevel,
        only: Option<&HashSet<String>>,
    ) -> Result<(), DbError> {
        let people = ("OnCallDutyPolicyEscalationRuleUser", "userId");
        let teams = ("OnCallDutyPolicyEscalationRuleTeam", "teamId");
        let schedules = (
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
        );
        for ((table, column), wanted, there) in [
            (people, &level.user_ids, &rule.user_ids),
            (teams, &level.team_ids, &rule.team_ids),
            (schedules, &level.schedule_ids, &rule.schedule_ids),
        ] {
            for id in wanted.iter().filter(|id| !there.contains(id)) {
                if only.is_some_and(|only| !only.contains(id)) {
                    continue;
                }
                let mut target = self.base();
                target.insert("onCallDutyPolicyId".into(), json!(policy_id));
                target.insert("onCallDutyPolicyEscalationRuleId".into(), json!(rule.id));
                target.insert(column.into(), json!(id));
                if table == schedules.0 {
                    target.insert("pageNextInRotation".into(), json!(false));
                }
                self.create_record(table, target, Map::new()).await?;
            }
        }
        Ok(())
    }
}

/// The levels of a policy, and the rules it has already.
struct PolicyLevels {
    levels: Vec<ResolvedLevel>,
    rules: Vec<ExistingRule>,
    /// Which of the rules each level is.
    of_levels: Vec<Option<usize>>,
    is_repeated: bool,
    /// Of a policy that is whole: the schedules that were unfinished when it
    /// came over, the only ones it is given.
    only_schedules: Option<HashSet<String>>,
}

impl PolicyLevels {
    fn rule_of(&self, index: usize) -> Option<&ExistingRule> {
        self.rules
            .get(self.of_levels.get(index).copied().flatten()?)
    }

    /// Whether level `index` has a rule when the import is done. The Free plan
    /// has room for one rule only.
    fn stays(&self, index: usize, level: &ResolvedLevel, is_one_level: bool) -> bool {
        if self.rule_of(index).is_some() {
            return true;
        }
        let is_wanted = match &self.only_schedules {
            Some(only) => level.schedule_ids.iter().any(|id| only.contains(id)),
            None => pages_someone(level),
        };
        is_wanted && !(is_one_level && !self.rules.is_empty())
    }

    fn waits(&self, is_one_level: bool) -> StepWaits {
        let steps: Vec<(f64, bool)> = self
            .levels
            .iter()
            .enumerate()
            .map(|(index, level)| {
                (
                    level.level.escalate_after_minutes,
                    self.stays(index, level, is_one_level),
                )
            })
            .collect();
        StepWaits::new(&steps, self.is_repeated)
    }

    /// Whether level `index` is the first that has a rule when the import is done.
    fn is_first_of(&self, index: usize, waits: &StepWaits) -> bool {
        waits.of_steps.iter().position(Option::is_some) == Some(index)
    }

    /// Whether the rule of level `index` waits what an import gave it, and
    /// nobody has set it since. A policy that is whole keeps its waits.
    fn waits_as_imported(&self, index: usize, rule: &ExistingRule) -> bool {
        if self.only_schedules.is_some() {
            return false;
        }
        let steps: Vec<(f64, bool)> = self
            .levels
            .iter()
            .zip(&self.of_levels)
            .map(|(level, rule)| (level.level.escalate_after_minutes, rule.is_some()))
            .collect();
        let is_given = |minutes| is_wait_of_an_import(&steps, self.is_repeated, index, minutes);
        rule.pages_nobody() || rule.minutes.is_none_or(is_given)
    }
}
