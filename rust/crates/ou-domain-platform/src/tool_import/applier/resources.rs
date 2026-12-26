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
        let (service_id, _) = self.create_record("Service", data, Map::new()).await?;
        let record = self.remember(item, &service_id, false, None, None).await?;
        for (team_id, team_name) in
            self.resolve_owner_teams(&source.owner_team_source_ids, &mut notes)
        {
            let mut owner = self.base();
            owner.insert("serviceId".into(), json!(service_id));
            owner.insert("teamId".into(), json!(team_id));
            owner.insert("isOwnerNotified".into(), json!(true));
            self.add_part(&mut notes, &team_name, "ServiceOwnerTeam", owner)
                .await;
        }
        self.complete(&record).await?;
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

    pub(super) async fn create_schedule(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let Some(source) = self
            .input
            .snapshot
            .schedules
            .iter()
            .find(|schedule| schedule.source_id == item.source_id)
            .cloned()
        else {
            return Err(ItemError::Failed(format!(
                "{} is no longer in what was read.",
                item.name
            )));
        };
        let mut notes = Vec::new();
        let timezone =
            resolve_imported_timezone(&source.timezone).unwrap_or_else(|| "UTC".to_string());
        let groups = if source.rotations.is_empty() {
            vec![Vec::new()]
        } else {
            group_rotations_into_schedules(&source.rotations)
        };
        let mut schedule_ids: Vec<String> = Vec::new();
        let mut left_out_people: Vec<String> = Vec::new();
        for (group_index, group) in groups.iter().enumerate() {
            let name = group_schedule_name(
                &source.name,
                group_index,
                group,
                &groups,
                TOOL_IMPORT_MAX_NAME_LENGTH,
            );
            let mut data = self.base();
            data.insert("timezone".into(), json!(timezone));
            if let Some(description) = &source.description {
                data.insert("description".into(), json!(description));
            }
            let (schedule_id, made_name) = self
                .create_named("OnCallDutyPolicySchedule", &name, data, &mut notes)
                .await?;
            schedule_ids.push(schedule_id.clone());
            let record = self
                .remember(
                    item,
                    &schedule_id,
                    false,
                    Some(group_source_id(&source.source_id, group_index)),
                    Some(&made_name),
                )
                .await?;
            let mut order = 1;
            for rotation in group {
                let mut user_ids: Vec<String> = Vec::new();
                for person_id in &rotation.participant_source_ids {
                    match self.resolved_ids(Kind::Person, person_id).first() {
                        Some(user_id) => user_ids.push(user_id.clone()),
                        None => {
                            if !left_out_people.contains(person_id) {
                                left_out_people.push(person_id.clone());
                            }
                        }
                    }
                }
                if user_ids.is_empty() {
                    notes.push(note_with(
                        NoteCode::RotationNobody,
                        [("rotation", NoteValue::from(&rotation.name))],
                    ));
                    continue;
                }
                let mut layer =
                    layer_columns(rotation, &rotation.name, order, &timezone, self.input.now);
                layer.insert("projectId".into(), json!(self.input.project_id));
                layer.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                let (layer_id, _) = self
                    .create_record("OnCallDutyPolicyScheduleLayer", layer, Map::new())
                    .await?;
                order += 1;
                for (index, user_id) in user_ids.iter().enumerate() {
                    let mut layer_user = self.base();
                    layer_user.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                    layer_user.insert("onCallDutyPolicyScheduleLayerId".into(), json!(layer_id));
                    layer_user.insert("userId".into(), json!(user_id));
                    layer_user.insert("order".into(), json!(index + 1));
                    self.create_record("OnCallDutyPolicyScheduleLayerUser", layer_user, Map::new())
                        .await?;
                }
            }
            let mut owner_notes = Vec::new();
            for (team_id, team_name) in
                self.resolve_owner_teams(&source.owner_team_source_ids, &mut owner_notes)
            {
                let mut owner = self.base();
                owner.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                owner.insert("teamId".into(), json!(team_id));
                owner.insert("isOwnerNotified".into(), json!(true));
                self.add_part(
                    &mut owner_notes,
                    &team_name,
                    "OnCallDutyPolicyScheduleOwnerTeam",
                    owner,
                )
                .await;
            }
            if group_index == 0 {
                notes.extend(owner_notes);
            }
            self.complete(&record).await?;
        }
        for person_id in &left_out_people {
            notes.push(self.person_left_out(person_id));
        }
        self.resolve(item.kind, &item.source_id, &schedule_ids);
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

    pub(super) async fn create_policy(
        &mut self,
        item: &ToolImportPlanItem,
    ) -> Result<(), ItemError> {
        let Some(source) = self
            .input
            .snapshot
            .policies
            .iter()
            .find(|policy| policy.source_id == item.source_id)
            .cloned()
        else {
            return Err(ItemError::Failed(format!(
                "{} is no longer in what was read.",
                item.name
            )));
        };
        let mut notes = Vec::new();
        let schedule_parts = self.read_schedule_parts(&source).await?;
        let resolved: Vec<ResolvedLevel> = source
            .levels
            .iter()
            .take(TOOL_IMPORT_MAX_LEVELS_PER_POLICY)
            .enumerate()
            .map(|(index, level)| {
                let mut level_notes = Vec::new();
                let user_ids =
                    self.resolve_targets(Kind::Person, &level.person_source_ids, &mut level_notes);
                let team_ids =
                    self.resolve_targets(Kind::Team, &level.team_source_ids, &mut level_notes);
                let schedule_ids = self.resolve_schedules(level, &schedule_parts, &mut level_notes);
                ResolvedLevel {
                    level: level.clone(),
                    position: index + 1,
                    notes: level_notes,
                    user_ids,
                    team_ids,
                    schedule_ids,
                }
            })
            .collect();
        if !resolved.iter().any(pages_someone) {
            for level in &resolved {
                notes.extend(level.notes.iter().cloned());
            }
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::NothingToPage)),
                None,
                notes,
            );
            return Ok(());
        }
        let steps: Vec<(f64, bool)> = resolved
            .iter()
            .map(|level| (level.level.escalate_after_minutes, pages_someone(level)))
            .collect();
        let waits = StepWaits::new(&steps, source.repeat_times > 0);
        // The preview did not know who would not be ticked.
        let mut item = item.clone();
        note_first_wait(
            &mut item.notes,
            noted_first_wait(&source.notes) + waits.before_first,
        );
        let mut levels: Vec<(&ResolvedLevel, Option<f64>)> =
            resolved.iter().zip(waits.of_steps).collect();
        if self.input.is_limited_to_one_level_per_policy {
            levels.retain(|(_, wait)| wait.is_some());
            levels.truncate(1);
        }
        for (level, _) in &levels {
            notes.extend(level.notes.iter().cloned());
        }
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
        // Hold the policy's "On-Call Policy Created" announcement until the owner teams
        // added below are in (`CreatedNotificationHold`, as the `Caller`, #14706), so
        // workspace notification rules matching on owner teams see them; the owner rows
        // are written told, as Node's.
        let (policy_id, _) = self
            .create_named_with_hold(
                "OnCallDutyPolicy",
                &source.name,
                data,
                Map::new(),
                true,
                &mut notes,
            )
            .await?;
        let policy_record = WorkspaceRecord::new(
            &self.input.project_id,
            WorkspaceEventType::OnCallDutyPolicy,
            &policy_id,
        );
        let setup: Result<String, ItemError> = async {
            let record = self.remember(&item, &policy_id, false, None, None).await?;
            let mut order = 1;
            for (level, wait) in &levels {
                let Some(wait) = wait else {
                    notes.push(note_with(
                        NoteCode::PolicyLevelLeftOut,
                        [("level", NoteValue::from(level.position))],
                    ));
                    continue;
                };
                let mut rule = self.base();
                rule.insert("onCallDutyPolicyId".into(), json!(policy_id));
                #[allow(clippy::cast_possible_truncation)]
                let minutes = (wait.round() as i64).max(1);
                rule.insert("escalateAfterInMinutes".into(), json!(minutes));
                rule.insert("order".into(), json!(order));
                let mut misc = Map::new();
                misc.insert("users".into(), json!(level.user_ids));
                misc.insert("teams".into(), json!(level.team_ids));
                misc.insert("onCallSchedules".into(), json!(level.schedule_ids));
                self.create_record("OnCallDutyPolicyEscalationRule", rule, misc)
                    .await?;
                order += 1;
            }
            for (team_id, team_name) in
                self.resolve_owner_teams(&source.owner_team_source_ids, &mut notes)
            {
                let mut owner = self.base();
                owner.insert("onCallDutyPolicyId".into(), json!(policy_id));
                owner.insert("teamId".into(), json!(team_id));
                owner.insert("isOwnerNotified".into(), json!(true));
                self.add_part(&mut notes, &team_name, "OnCallDutyPolicyOwnerTeam", owner)
                    .await;
            }
            Ok(record)
        }
        .await;
        record_follow_up::let_go(self.input.service.primary_pool(), &policy_record, false).await;
        let record = setup?;
        self.complete(&record).await?;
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
}
