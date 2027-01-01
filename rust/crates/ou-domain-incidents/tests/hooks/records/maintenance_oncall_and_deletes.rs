use super::*;

/// `ScheduledMaintenanceStateTimelineHooks`: forward-only transitions, neighbor stitching,
/// `ScheduledMaintenance.currentScheduledMaintenanceStateId` updates, skipped subscriber
/// notification status, sole-row delete refusal, and delete re-stitching + state restoration.
#[tokio::test]
async fn scheduled_maintenance_state_timeline_transitions_stitching_and_deletes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let svc = service(&pool)?;
    let ada = member(USER_A);

    let sm_scheduled = "d1d1d1d1-0001-4000-8000-000000000001";
    let sm_ongoing = "d1d1d1d1-0002-4000-8000-000000000002";
    let sm_ended = "d1d1d1d1-0003-4000-8000-000000000003";
    let sm_event = "d2d2d2d2-0001-4000-8000-000000000001";

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState")
           VALUES
           ($1::uuid, 1, $4::uuid, 'Scheduled', 'scheduled', '#000000', 1, true, false, false),
           ($2::uuid, 1, $4::uuid, 'Ongoing', 'ongoing', '#f59e0b', 2, false, true, false),
           ($3::uuid, 1, $4::uuid, 'Ended', 'ended', '#22c55e', 3, false, false, true)"#,
    )
    .bind(sm_scheduled)
    .bind(sm_ongoing)
    .bind(sm_ended)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "version", "projectId", "title", "slug", "startsAt", "endsAt", "currentScheduledMaintenanceStateId")
           VALUES
           ($1::uuid, 1, $2::uuid, 'Database Migration', 'database-migration', '2026-12-20T00:00:00Z', '2026-12-20T02:00:00Z', $3::uuid)"#,
    )
    .bind(sm_event)
    .bind(PROJECT)
    .bind(sm_scheduled)
    .execute(&pool)
    .await?;

    let tl_table = find_table("ScheduledMaintenanceStateTimeline")
        .ok_or("ScheduledMaintenanceStateTimeline table")?;

    let t1 = "2026-12-20T00:00:00.000Z";
    let t2 = "2026-12-20T00:30:00.000Z";
    let t3 = "2026-12-20T01:00:00.000Z";
    let t4 = "2026-12-20T02:00:00.000Z";

    // 1. First row: sets isOwnerNotified = true and Skipped status when notify = false.
    let first = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_scheduled,
            "startsAt": t1,
            "shouldStatusPageSubscribersBeNotified": false,
        }),
        &ada,
    )
    .await?;
    let first_id = Uuid::parse_str(&id(&first))?;
    assert_eq!(first["isOwnerNotified"], json!(true));
    assert_eq!(first["subscriberNotificationStatus"], json!("Skipped"));
    assert_eq!(
        first["subscriberNotificationStatusMessage"],
        json!(
            "Notifications skipped as subscribers are not to be notified for this scheduled maintenance state change."
        )
    );

    // 2. Deleting the sole remaining state row is refused.
    let sole_del = svc
        .delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
        .await;
    assert_eq!(
        sole_del.err(),
        Some(DbError::BadData(
            "The event's only state can't be deleted: a maintenance event always has a state. To change it, add a new state."
                .to_string()
        ))
    );

    // 3. Repeating the same state is refused.
    let same_state = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_scheduled,
            "startsAt": t2,
        }),
        &ada,
    )
    .await;
    assert_eq!(
        refusal(same_state),
        "Scheduled Maintenance state cannot be same as previous state."
    );

    // 4. Transition to Ended at T3 stitches first.endsAt = T3 and updates event's current state.
    let ended = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_ended,
            "startsAt": t3,
        }),
        &ada,
    )
    .await?;
    let ended_id = Uuid::parse_str(&id(&ended))?;
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_ended)
    );

    // 5. Backward transition from Ended -> Ongoing at T4 > T3 is refused.
    let backward = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceStateId": sm_ongoing,
            "startsAt": t4,
        }),
        &ada,
    )
    .await;
    assert_eq!(
        refusal(backward),
        "Scheduled Maintenance cannot transition to Ongoing state from Ended state because Ongoing is before Ended in the order of scheduled maintenance states."
    );

    // 6. Backdated middle insert (Ongoing at T2) stitches first.endsAt = T2, ongoing.endsAt = T3,
    //    and leaves ScheduledMaintenance.currentScheduledMaintenanceStateId at Ended.
    let ongoing = create(
        &svc,
        "ScheduledMaintenanceStateTimeline",
        json!({
            "projectId": PROJECT,
            "scheduledMaintenanceId": sm_event,
            "scheduledMaintenanceState": { "_id": sm_ongoing },
            "startsAt": t2,
        }),
        &ada,
    )
    .await?;
    let ongoing_id = Uuid::parse_str(&id(&ongoing))?;
    assert_eq!(
        ongoing["endsAt"].as_str().map(at).transpose()?,
        Some(at(t3)?)
    );

    let load_timeline = || {
        let pool = &pool;
        async move {
            sqlx::query_as::<_, (String, DateTime<Utc>, Option<DateTime<Utc>>)>(
                r#"SELECT "scheduledMaintenanceStateId"::text, "startsAt", "endsAt"
                   FROM "ScheduledMaintenanceStateTimeline"
                   WHERE "scheduledMaintenanceId" = $1::uuid AND "deletedAt" IS NULL
                   ORDER BY "startsAt""#,
            )
            .bind(sm_event)
            .fetch_all(pool)
            .await
        }
    };

    assert_eq!(
        load_timeline().await?,
        vec![
            (sm_scheduled.to_string(), at(t1)?, Some(at(t2)?)),
            (sm_ongoing.to_string(), at(t2)?, Some(at(t3)?)),
            (sm_ended.to_string(), at(t3)?, None),
        ]
    );
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_ended)
    );

    // 7. Deleting the middle row (Ongoing) re-stitches first.endsAt = T3; Ended remains current.
    assert_eq!(
        svc.delete_by(tl_table, DeleteBy::by_id(ongoing_id, ada.clone()))
            .await?,
        1
    );
    assert_eq!(
        load_timeline().await?,
        vec![
            (sm_scheduled.to_string(), at(t1)?, Some(at(t3)?)),
            (sm_ended.to_string(), at(t3)?, None),
        ]
    );
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_ended)
    );

    // 8. Deleting the latest row (Ended) clears first.endsAt to NULL and restores current state
    //    to Scheduled.
    assert_eq!(
        svc.delete_by(tl_table, DeleteBy::by_id(ended_id, ada))
            .await?,
        1
    );
    assert_eq!(
        load_timeline().await?,
        vec![(sm_scheduled.to_string(), at(t1)?, None)]
    );
    assert_eq!(
        column(
            &pool,
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            sm_event
        )
        .await?
        .as_deref(),
        Some(sm_scheduled)
    );

    Ok(())
}

/// `#14413`: Creating an `Incident`, `Alert`, `IncidentEpisode`, or `AlertEpisode` with an
/// on-call duty policy (directly attached OR matched by a project on-call rule) stamps
/// `onCallPoliciesStartedAt`, creates a real (`is_test_page = false`) `OnCallDutyPolicyExecutionLog`
/// row, and kicks off real Level 1 paging through `execute_pending_runs`.
#[tokio::test]
async fn creating_incidents_alerts_and_episodes_schedules_and_pages_real_on_call_policies(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;

    let policy_rule = "c7c7c7c7-0002-4000-8000-000000000002";
    let policy_observer = "c7c7c7c7-0003-4000-8000-000000000003";
    let esc_1 = Uuid::new_v4();
    let esc_2 = Uuid::new_v4();
    let esc_3 = Uuid::new_v4();
    let esc_u1 = Uuid::new_v4();
    let esc_u2 = Uuid::new_v4();
    let esc_u3 = Uuid::new_v4();

    // Seed two additional policies and a Level 1 escalation rule targeting USER_A on each policy.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug") VALUES
               ('{policy_rule}', 1, '{PROJECT}', 'Rule Policy', 'rule-policy'),
               ('{policy_observer}', 1, '{PROJECT}', 'Observer Policy', 'observer-policy');
           INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes") VALUES
               ('{esc_1}', 1, '{PROJECT}', '{POLICY}', 'Level 1', 1, 15),
               ('{esc_2}', 1, '{PROJECT}', '{policy_rule}', 'Level 1', 1, 15),
               ('{esc_3}', 1, '{PROJECT}', '{policy_observer}', 'Level 1', 1, 15);
           INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId") VALUES
               ('{esc_u1}', 1, '{PROJECT}', '{POLICY}', '{esc_1}', '{USER_A}'),
               ('{esc_u2}', 1, '{PROJECT}', '{policy_rule}', '{esc_2}', '{USER_A}'),
               ('{esc_u3}', 1, '{PROJECT}', '{policy_observer}', '{esc_3}', '{USER_A}');"#
    )))
    .execute(&pool)
    .await?;

    // Seed catch-all / filtered project On-Call Rules (including an Observers rule for Incidents).
    let inc_rule_id = Uuid::new_v4();
    let inc_obs_rule_id = Uuid::new_v4();
    let alert_rule_id = Uuid::new_v4();
    let inc_ep_rule_id = Uuid::new_v4();
    let alert_ep_rule_id = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{inc_rule_id}', 1, '{PROJECT}', 'All Incidents', true, 'Right Away', 'Responders'),
                  ('{inc_obs_rule_id}', 1, '{PROJECT}', 'Observe Checkout', true, 'Right Away', 'Observers');
           UPDATE "IncidentOnCallRule" SET "incidentTitlePattern" = 'Checkout' WHERE "_id" = '{inc_obs_rule_id}';
           INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{inc_rule_id}', '{policy_rule}'),
                  ('{inc_obs_rule_id}', '{policy_observer}');

           INSERT INTO "AlertOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{alert_rule_id}', 1, '{PROJECT}', 'All Alerts', true, 'Right Away', 'Responders');
           INSERT INTO "AlertOnCallRuleOnCallDutyPolicy" ("alertOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{alert_rule_id}', '{policy_rule}');

           INSERT INTO "IncidentEpisodeOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{inc_ep_rule_id}', 1, '{PROJECT}', 'All Incident Episodes', true, 'Right Away', 'Responders');
           INSERT INTO "IncidentEpisodeOnCallRuleOnCallDutyPolicy" ("incidentEpisodeOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{inc_ep_rule_id}', '{policy_rule}');

           INSERT INTO "AlertEpisodeOnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "whenToPage", "pageAs")
           VALUES ('{alert_ep_rule_id}', 1, '{PROJECT}', 'All Alert Episodes', true, 'Right Away', 'Responders');
           INSERT INTO "AlertEpisodeOnCallRuleOnCallDutyPolicy" ("alertEpisodeOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{alert_ep_rule_id}', '{policy_rule}');"#
    )))
    .execute(&pool)
    .await?;

    let svc = records(&pool)?;
    let root = root_in_project();

    // 1. Open Incident with direct POLICY -> schedules POLICY (direct), policy_rule (rule), and policy_observer (observer).
    let inc = create(
        &svc,
        "Incident",
        json!({
            "projectId": PROJECT,
            "title": "Checkout DB unreachable",
            "incidentSeverityId": SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let inc_id = id(&inc);
    assert!(
        column(&pool, "Incident", "onCallPoliciesStartedAt", &inc_id)
            .await?
            .is_some(),
        "Incident.onCallPoliciesStartedAt must be stamped"
    );

    let inc_runs: Vec<(String, String, String, Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType",
                  "testPageRecordKind", "isObserverPage"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(inc_runs.len(), 3);
    assert_eq!(
        inc_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Incident Created".to_string(),
                None,
                false
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Incident Created".to_string(),
                None,
                false
            ),
            (
                policy_observer.to_string(),
                "Scheduled".to_string(),
                "Incident Created".to_string(),
                None,
                true
            ),
        ]
    );
    // Observer policy must NOT be attached to IncidentOnCallDutyPolicy; responder rule policy MUST be attached.
    let inc_attached: Vec<String> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId"::text FROM "IncidentOnCallDutyPolicy"
           WHERE "incidentId" = $1::uuid ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(inc_attached, vec![POLICY, policy_rule]);

    // 1b. Incident created ALREADY Acknowledged must NOT page on call.
    let ack_inc = create(
        &svc,
        "Incident",
        json!({
            "projectId": PROJECT,
            "title": "Already acknowledged incident",
            "incidentSeverityId": SEVERITY,
            "currentIncidentStateId": ACKNOWLEDGED,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let ack_inc_id = id(&ack_inc);
    let ack_runs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1::uuid"#,
    )
    .bind(&ack_inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ack_runs, 0, "acknowledged-at-create incident must not page");

    // 2. Open Alert with direct POLICY -> schedules POLICY + policy_rule.
    let alert = create(
        &svc,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "High CPU alert",
            "alertSeverityId": ALERT_SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let alert_id = id(&alert);
    assert!(column(&pool, "Alert", "onCallPoliciesStartedAt", &alert_id)
        .await?
        .is_some());
    let alert_runs: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType", "testPageRecordKind"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByAlertId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&alert_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        alert_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Alert Created".to_string(),
                None
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Alert Created".to_string(),
                None
            ),
        ]
    );

    // 3. Open IncidentEpisode with direct POLICY -> schedules POLICY + policy_rule.
    let inc_ep = create(
        &svc,
        "IncidentEpisode",
        json!({
            "projectId": PROJECT,
            "title": "Checkout Outage Episode",
            "incidentSeverityId": SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let inc_ep_id = id(&inc_ep);
    assert!(column(
        &pool,
        "IncidentEpisode",
        "onCallPoliciesStartedAt",
        &inc_ep_id
    )
    .await?
    .is_some());
    assert_eq!(
        column(
            &pool,
            "IncidentEpisode",
            "isOnCallPolicyExecuted",
            &inc_ep_id
        )
        .await?
        .as_deref(),
        Some("true")
    );
    let inc_ep_runs: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType", "testPageRecordKind"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&inc_ep_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        inc_ep_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Incident Episode Created".to_string(),
                None
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Incident Episode Created".to_string(),
                None
            ),
        ]
    );

    // 4. Open AlertEpisode with direct POLICY -> schedules POLICY + policy_rule.
    let alert_ep = create(
        &svc,
        "AlertEpisode",
        json!({
            "projectId": PROJECT,
            "title": "CPU Spike Episode",
            "alertSeverityId": ALERT_SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?;
    let alert_ep_id = id(&alert_ep);
    assert!(column(
        &pool,
        "AlertEpisode",
        "onCallPoliciesStartedAt",
        &alert_ep_id
    )
    .await?
    .is_some());
    assert_eq!(
        column(
            &pool,
            "AlertEpisode",
            "isOnCallPolicyExecuted",
            &alert_ep_id
        )
        .await?
        .as_deref(),
        Some("true")
    );
    let alert_ep_runs: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId"::text, "status", "userNotificationEventType", "testPageRecordKind"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByAlertEpisodeId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(&alert_ep_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        alert_ep_runs,
        vec![
            (
                POLICY.to_string(),
                "Scheduled".to_string(),
                "Alert Episode Created".to_string(),
                None
            ),
            (
                policy_rule.to_string(),
                "Scheduled".to_string(),
                "Alert Episode Created".to_string(),
                None
            ),
        ]
    );

    // 5. Run `execute_pending_runs` (the worker job) -> promotes every Scheduled run and pages USER_A!
    let cache = LocalCacheBackend::new(128);
    let oncall_store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(pool.clone(), String::new(), None));
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(Arc::clone(
        &oncall_store,
    )));
    let msg_cfg = RunMessageConfig::default();
    let report = execute_pending_runs(
        ExecutePendingDeps {
            pool: &pool,
            cache: &cache,
            oncall_store: Arc::clone(&oncall_store),
            dispatcher: dispatcher.clone(),
            run_message_config: &msg_cfg,
        },
        Utc::now() + chrono::Duration::seconds(5),
        &|| false,
    )
    .await?;
    assert_eq!(
        report.advanced, 9,
        "all 9 scheduled runs (3 incident + 2 alert + 2 inc ep + 2 alert ep) must advance"
    );
    let sent = dispatcher.sent();
    assert!(
        sent.len() >= 4,
        "at least one real page dispatched per created record (incident, alert, inc ep, alert ep), got: {}",
        sent.len()
    );
    assert!(sent.iter().all(|msg| msg.target_id == USER_A));
    Ok(())
}

/// `#14406`: State timeline delete hooks for `IncidentStateTimeline`, `AlertStateTimeline`,
/// `IncidentEpisodeStateTimeline`, and `AlertEpisodeStateTimeline`: refuse deleting the sole
/// remaining row, re-stitch neighbor `endsAt`, restore `current*StateId`, and clear/restore
/// episode `resolvedAt`.
#[test]
fn state_timeline_delete_hooks_protect_sole_row_restitch_and_restore_all_four_tables() -> TestResult
{
    crate::common::on_a_deep_stack(state_timeline_delete_hooks)
}

async fn state_timeline_delete_hooks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;

    let alert_resolved = "c2c2c2c2-0003-4000-8000-000000000003";
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1::uuid, 1, $2::uuid, 'Resolved', '#00FF00', 3, false, false, true)"#,
    )
    .bind(alert_resolved)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let svc = records(&pool)?;
    let ada = member(USER_A);
    let root = root_in_project();
    let t1 = "2026-12-20T00:00:00.000Z";
    let t2 = "2026-12-20T00:30:00.000Z";
    let t3 = "2026-12-20T01:00:00.000Z";

    // 1. IncidentStateTimeline
    {
        let inc = create(
            &svc,
            "Incident",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete incident",
                "incidentSeverityId": SEVERITY,
                "declaredAt": t1,
            }),
            &root,
        )
        .await?;
        let inc_id = id(&inc);
        let tl_table = find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid"#,
        )
        .bind(&inc_id)
        .fetch_one(&pool)
        .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::Incident).to_string()
            ))
        );

        let ack = create(
            &svc,
            "IncidentStateTimeline",
            json!({"projectId": PROJECT, "incidentId": inc_id, "incidentStateId": ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "IncidentStateTimeline",
            json!({"projectId": PROJECT, "incidentId": inc_id, "incidentStateId": RESOLVED, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;

        // Delete middle row (Acknowledged) -> re-stitches first.endsAt = t3, keeps Resolved.
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "incidentStateId"::text, "startsAt", "endsAt"
               FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&inc_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            rows,
            vec![
                (CREATED.to_string(), at(t1)?, Some(at(t3)?)),
                (RESOLVED.to_string(), at(t3)?, None),
            ]
        );
        assert_eq!(
            column(&pool, "Incident", "currentIncidentStateId", &inc_id)
                .await?
                .as_deref(),
            Some(RESOLVED)
        );

        // Delete latest row (Resolved) -> clears first.endsAt and restores current state to CREATED.
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "incidentStateId"::text, "startsAt", "endsAt"
               FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&inc_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "Incident", "currentIncidentStateId", &inc_id)
                .await?
                .as_deref(),
            Some(CREATED)
        );
    }

    // 2. AlertStateTimeline
    {
        let alert = create(
            &svc,
            "Alert",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete alert",
                "alertSeverityId": ALERT_SEVERITY,
            }),
            &root,
        )
        .await?;
        let alert_id = id(&alert);
        let tl_table = find_table("AlertStateTimeline").ok_or("AlertStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid"#,
        )
        .bind(&alert_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(r#"UPDATE "AlertStateTimeline" SET "startsAt" = $2 WHERE "_id" = $1"#)
            .bind(first_id)
            .bind(at(t1)?)
            .execute(&pool)
            .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::Alert).to_string()
            ))
        );

        let ack = create(
            &svc,
            "AlertStateTimeline",
            json!({"projectId": PROJECT, "alertId": alert_id, "alertStateId": ALERT_ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "AlertStateTimeline",
            json!({"projectId": PROJECT, "alertId": alert_id, "alertStateId": alert_resolved, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "alertStateId"::text, "startsAt", "endsAt"
               FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&alert_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(ALERT_CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "Alert", "currentAlertStateId", &alert_id)
                .await?
                .as_deref(),
            Some(ALERT_CREATED)
        );
    }

    // 3. IncidentEpisodeStateTimeline
    {
        let ep = create(
            &svc,
            "IncidentEpisode",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete incident episode",
                "incidentSeverityId": SEVERITY,
                "declaredAt": t1,
            }),
            &root,
        )
        .await?;
        let ep_id = id(&ep);
        let tl_table =
            find_table("IncidentEpisodeStateTimeline").ok_or("IncidentEpisodeStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentEpisodeStateTimeline" WHERE "incidentEpisodeId" = $1::uuid"#,
        )
        .bind(&ep_id)
        .fetch_one(&pool)
        .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::IncidentEpisode).to_string()
            ))
        );

        let ack = create(
            &svc,
            "IncidentEpisodeStateTimeline",
            json!({"projectId": PROJECT, "incidentEpisodeId": ep_id, "incidentStateId": ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "IncidentEpisodeStateTimeline",
            json!({"projectId": PROJECT, "incidentEpisodeId": ep_id, "incidentStateId": RESOLVED, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;
        assert!(
            column(&pool, "IncidentEpisode", "resolvedAt", &ep_id)
                .await?
                .is_some(),
            "resolving episode must set resolvedAt"
        );

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada.clone()))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "incidentStateId"::text, "startsAt", "endsAt"
               FROM "IncidentEpisodeStateTimeline" WHERE "incidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&ep_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "IncidentEpisode", "currentIncidentStateId", &ep_id)
                .await?
                .as_deref(),
            Some(CREATED)
        );
        assert_eq!(
            column(&pool, "IncidentEpisode", "resolvedAt", &ep_id).await?,
            None,
            "deleting resolved state row must clear episode resolvedAt"
        );
    }

    // 4. AlertEpisodeStateTimeline
    {
        let ep = create(
            &svc,
            "AlertEpisode",
            json!({
                "projectId": PROJECT,
                "title": "Timeline delete alert episode",
                "alertSeverityId": ALERT_SEVERITY,
            }),
            &root,
        )
        .await?;
        let ep_id = id(&ep);
        let tl_table =
            find_table("AlertEpisodeStateTimeline").ok_or("AlertEpisodeStateTimeline")?;
        let first_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertEpisodeStateTimeline" WHERE "alertEpisodeId" = $1::uuid"#,
        )
        .bind(&ep_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(r#"UPDATE "AlertEpisodeStateTimeline" SET "startsAt" = $2 WHERE "_id" = $1"#)
            .bind(first_id)
            .bind(at(t1)?)
            .execute(&pool)
            .await?;

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(first_id, ada.clone()))
                .await
                .err(),
            Some(DbError::BadData(
                only_state_delete_message(StateTimelineRecordKind::AlertEpisode).to_string()
            ))
        );

        let ack = create(
            &svc,
            "AlertEpisodeStateTimeline",
            json!({"projectId": PROJECT, "alertEpisodeId": ep_id, "alertStateId": ALERT_ACKNOWLEDGED, "startsAt": t2}),
            &ada,
        )
        .await?;
        let ack_id = Uuid::parse_str(&id(&ack))?;
        let res = create(
            &svc,
            "AlertEpisodeStateTimeline",
            json!({"projectId": PROJECT, "alertEpisodeId": ep_id, "alertStateId": alert_resolved, "startsAt": t3}),
            &ada,
        )
        .await?;
        let res_id = Uuid::parse_str(&id(&res))?;
        assert!(
            column(&pool, "AlertEpisode", "resolvedAt", &ep_id)
                .await?
                .is_some(),
            "resolving alert episode must set resolvedAt"
        );

        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(ack_id, ada.clone()))
                .await?,
            1
        );
        assert_eq!(
            svc.delete_by(tl_table, DeleteBy::by_id(res_id, ada))
                .await?,
            1
        );
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "alertStateId"::text, "startsAt", "endsAt"
               FROM "AlertEpisodeStateTimeline" WHERE "alertEpisodeId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(&ep_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows, vec![(ALERT_CREATED.to_string(), at(t1)?, None)]);
        assert_eq!(
            column(&pool, "AlertEpisode", "currentAlertStateId", &ep_id)
                .await?
                .as_deref(),
            Some(ALERT_CREATED)
        );
        assert_eq!(
            column(&pool, "AlertEpisode", "resolvedAt", &ep_id).await?,
            None,
            "deleting resolved state row must clear alert episode resolvedAt"
        );
    }

    Ok(())
}

/// `#14443` Finding 8: updating `Incident.statusPages` recomputes `isScopedToStatusPages`,
/// strips direct client writes to `isScopedToStatusPages`, refuses adding status pages the
/// caller cannot read, and preserves hidden status pages already on the incident.
#[tokio::test]
async fn incident_update_recomputes_status_page_scope_and_enforces_read_access() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{LABELLED_PAGE}', 1, '{PROJECT}', 'Shop Page', 'shop-page');
           INSERT INTO "StatusPageLabel" ("statusPageId", "labelId")
           VALUES ('{LABELLED_PAGE}', '{LABEL}');"#
    )))
    .execute(&pool)
    .await?;

    let svc = records(&pool)?;
    let root = root_in_project();
    let incident_table = find_table("Incident").ok_or("Incident")?;

    // Editor who can edit incidents and read ONLY status pages carrying `LABEL` (`LABELLED_PAGE`).
    let mut read_shop_pages = UserPermission::allow("ReadProjectStatusPage");
    read_shop_pages.label_ids = vec![LABEL.to_string()];
    let editor = holding(
        Some(USER_A),
        vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("EditProjectIncident"),
            read_shop_pages,
        ],
    );

    // 1. Start with an unscoped incident (`isScopedToStatusPages == false`).
    let created = create(
        &svc,
        "Incident",
        json!({"projectId": PROJECT, "title": "API slowdown", "incidentSeverityId": SEVERITY}),
        &root,
    )
    .await?;
    let inc_id = id(&created);
    let inc_uuid = Uuid::parse_str(&inc_id)?;
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("false")
    );

    // 2. Trying to flip `isScopedToStatusPages` directly without writing `statusPages` is ignored.
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"isScopedToStatusPages": true, "title": "API slowdown updated"})),
        None,
        &editor,
    )
    .await?;
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("false")
    );

    // 3. Editor adds `LABELLED_PAGE` (readable) -> sets `isScopedToStatusPages = true`.
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": [{"_id": LABELLED_PAGE}]})),
        None,
        &editor,
    )
    .await?;
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("true")
    );

    // 4. Editor tries to add `STATUS_PAGE` (outside the labels they read status pages on) ->
    //    refused like a page that does not exist, as every record a write names that its writer
    //    may not read is (Node's `checkNamedLists`, before the hooks).
    let denied = svc
        .update_one_by_id(
            incident_table,
            inc_uuid,
            row(json!({"statusPages": [{"_id": LABELLED_PAGE}, {"_id": STATUS_PAGE}]})),
            None,
            &editor,
        )
        .await;
    assert_eq!(
        denied.as_ref().err(),
        Some(&DbError::BadData(format!(
            "This incident references records that are not in this project: Status Pages \"{STATUS_PAGE}\". Please pick values from this project and try again."
        )))
    );

    //    So is the page added by itself, which the hook never saw, and one added by somebody who
    //    may read no status page at all: it named a page to put the incident on all the same.
    let blind = holding(
        Some(USER_A),
        ["ReadProjectIncident", "EditProjectIncident"]
            .map(UserPermission::allow)
            .into(),
    );
    let by_entry = ListChange {
        add: vec![Uuid::parse_str(STATUS_PAGE)?],
        remove: Vec::new(),
    };
    let by_entry = ListChanges::from([("statusPages".to_string(), by_entry)]);
    let whole = json!({"statusPages": [{"_id": LABELLED_PAGE}, {"_id": STATUS_PAGE}]});
    let unreadable = DbError::NotAuthorized(unreadable_status_pages_message("incident"));
    for (sent, entries, who, refusal) in [
        (json!({}), Some(by_entry.clone()), &editor, denied.err()),
        (json!({}), Some(by_entry), &blind, Some(unreadable.clone())),
        (whole, None, &blind, Some(unreadable)),
    ] {
        let refused = svc
            .update_one_by_id(incident_table, inc_uuid, row(sent), entries, who)
            .await;
        assert_eq!(refused.err(), refusal);
    }
    let shown_on: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentStatusPage" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(shown_on, [LABELLED_PAGE]);

    // 5. Root scopes the incident to BOTH `LABELLED_PAGE` and `STATUS_PAGE` (hidden from editor).
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": [{"_id": LABELLED_PAGE}, {"_id": STATUS_PAGE}]})),
        None,
        &root,
    )
    .await?;

    // 6. Editor sends `statusPages: []` (clearing what they can see) -> `STATUS_PAGE` is preserved
    //    and `isScopedToStatusPages` stays `true`!
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": []})),
        None,
        &editor,
    )
    .await?;
    let remaining_pages: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentStatusPage" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(remaining_pages, vec![STATUS_PAGE]);
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("true")
    );

    // 7. Root clears all status pages -> `IncidentStatusPage` is empty and `isScopedToStatusPages` becomes `false`.
    svc.update_one_by_id(
        incident_table,
        inc_uuid,
        row(json!({"statusPages": []})),
        None,
        &root,
    )
    .await?;
    let cleared_pages: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentStatusPage" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(cleared_pages.is_empty());
    assert_eq!(
        column(&pool, "Incident", "isScopedToStatusPages", &inc_id)
            .await?
            .as_deref(),
        Some("false")
    );

    Ok(())
}

/// The on-call entries of the feed `table` keeps for its record `record_id`, oldest first:
/// what each says, and its colour.
async fn on_call_feed(
    pool: &PgPool,
    table: &str,
    record_column: &str,
    record_id: &str,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let event_column = format!("{}FeedEventType", &record_column[..record_column.len() - 2]);
    let sql = format!(
        r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "{table}"
           WHERE "{record_column}" = $1::uuid AND "{event_column}" = 'OnCallPolicy'
           ORDER BY "postedAt", "createdAt", "_id""#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_all(pool)
        .await
}

/// `#15908`, Node's `OnCallDutyPolicyExecutionLogService.onCreateSuccess` and
/// `onUpdateSuccess`: an incident's and an alert's policy run says in the record's feed that it
/// started paging as it is created, and how it ended once its record is handled - once each, in
/// Node's words and colours - while paging in between is no news of its own.
#[test]
fn an_on_call_runs_start_and_ending_are_told_once_each_in_its_records_feed() -> TestResult {
    crate::common::on_a_deep_stack(runs_tell_their_records_feed)
}

async fn runs_tell_their_records_feed() -> TestResult {
    const YELLOW: &str = "#ffbf53";
    const GREEN: &str = "#22c55e";
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let (level, level_user) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
           VALUES ('{level}', 1, '{PROJECT}', '{POLICY}', 'Level 1', 1, 15);
           INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ('{level_user}', 1, '{PROJECT}', '{POLICY}', '{level}', '{USER_A}');"#
    )))
    .execute(&pool)
    .await?;
    let svc = records(&pool)?;
    let root = root_in_project();
    let policy =
        format!("[Primary](http://localhost/dashboard/{PROJECT}/on-call-duty/policies/{POLICY})");
    let started = (
        format!("On-call policy **{policy}** started paging."),
        YELLOW.to_string(),
    );

    // Each record starts its policy as it is created: the run says it started paging.
    let incident = id(&create(
        &svc,
        "Incident",
        json!({
            "projectId": PROJECT,
            "title": "Checkout down",
            "incidentSeverityId": SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?);
    let alert = id(&create(
        &svc,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "High CPU",
            "alertSeverityId": ALERT_SEVERITY,
            "onCallDutyPolicies": [{"_id": POLICY}],
        }),
        &root,
    )
    .await?);
    assert_eq!(
        on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?,
        vec![started.clone()]
    );
    assert_eq!(
        on_call_feed(&pool, "AlertFeed", "alertId", &alert).await?,
        vec![started.clone()]
    );

    // The worker pages both runs, through a store that tells the record's feed of each run it
    // writes: paging says nothing more of the run itself.
    let cache = LocalCacheBackend::new(128);
    let oncall_store: Arc<dyn OnCallStore> = Arc::new(
        PgOnCallStore::new(pool.clone(), String::new(), None).with_paging_feed(PagingFeed::new(
            pool.clone(),
            Arc::new(records(&pool)?),
            DashboardUrl::default(),
        )),
    );
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(Arc::clone(
        &oncall_store,
    )));
    let msg_cfg = RunMessageConfig::default();
    let tick = || async {
        execute_pending_runs(
            ExecutePendingDeps {
                pool: &pool,
                cache: &cache,
                oncall_store: Arc::clone(&oncall_store),
                dispatcher: dispatcher.clone(),
                run_message_config: &msg_cfg,
            },
            Utc::now() + chrono::Duration::seconds(5),
            &|| false,
        )
        .await
    };
    assert_eq!(tick().await?.advanced, 2);
    let runs: Vec<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1::uuid OR "triggeredByAlertId" = $2::uuid"#,
    )
    .bind(&incident)
    .bind(&alert)
    .fetch_all(&pool)
    .await?;
    assert_eq!(runs, vec!["Executing".to_string(), "Executing".to_string()]);
    let paging_entries = |feed: Vec<(String, String)>| {
        feed.into_iter()
            .filter(|(markdown, _)| !markdown.contains(" is paging "))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        paging_entries(on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?),
        vec![started.clone()]
    );

    // The incident is resolved and the alert acknowledged, through their timelines: each run
    // stops, and says why.
    create(
        &svc,
        "IncidentStateTimeline",
        json!({"projectId": PROJECT, "incidentId": incident, "incidentStateId": RESOLVED}),
        &root,
    )
    .await?;
    create(
        &svc,
        "AlertStateTimeline",
        json!({"projectId": PROJECT, "alertId": alert, "alertStateId": ALERT_ACKNOWLEDGED}),
        &root,
    )
    .await?;
    let stopped = |noun: &str| {
        (
            format!(
                "On-call policy **{policy}** stopped paging because the {noun} is acknowledged or resolved."
            ),
            GREEN.to_string(),
        )
    };
    assert_eq!(
        paging_entries(on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?),
        vec![started.clone(), stopped("incident")]
    );
    assert_eq!(
        paging_entries(on_call_feed(&pool, "AlertFeed", "alertId", &alert).await?),
        vec![started.clone(), stopped("alert")]
    );

    // The worker's next minute finds nothing left to end: each was told once.
    assert_eq!(tick().await?.ended, 0);
    assert_eq!(
        paging_entries(on_call_feed(&pool, "IncidentFeed", "incidentId", &incident).await?),
        vec![started.clone(), stopped("incident")]
    );
    assert_eq!(
        paging_entries(on_call_feed(&pool, "AlertFeed", "alertId", &alert).await?),
        vec![started, stopped("alert")]
    );
    Ok(())
}
