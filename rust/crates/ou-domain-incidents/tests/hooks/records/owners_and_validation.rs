use super::*;

/// `OwnerRuleAssignment.addOwners` for a person's create: the owners they pick are added -
/// told of the incident by its "Created" notification, not as owners added - each once, and a
/// person may not hand over a monitor's roles.
#[tokio::test]
async fn the_owners_a_person_picks_are_added_once_the_incident_is_saved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let data = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let misc = json!({
        "ownerUsers": [USER_A, USER_B],
        // One team in two cases: its second row is refused by the owners' unique index.
        "ownerTeams": [TEAM, TEAM.to_uppercase(), ELSEWHERE_TEAM],
        "notifyOwners": true,
        "monitorCreateAdditions": {"memberRoles": [{"userId": USER_A, "roleId": ROLE}]},
    });
    let created = create_with_misc(&service, "Incident", data, misc, member(USER_A)).await?;
    let incident = id(&created);
    for (owner_table, owner_column, owner) in [
        ("IncidentOwnerUser", "userId", USER_A),
        ("IncidentOwnerTeam", "teamId", TEAM),
    ] {
        let sql = format!(
            r#"SELECT "{owner_column}"::text, "isOwnerNotified" FROM "{owner_table}" WHERE "incidentId" = $1::uuid"#
        );
        let owners: Vec<(String, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&incident)
            .fetch_all(&pool)
            .await?;
        assert_eq!(owners, [(owner.to_string(), true)], "{owner_table}");
    }
    let roles: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "IncidentMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_one(&pool)
    .await?;
    assert_eq!(roles, 0);
    Ok(())
}

/// How many incidents and alerts the project has, and the numbers it has handed out.
async fn records_and_numbers(pool: &PgPool) -> Result<(i64, i64, i64, i64), sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT (SELECT count(*) FROM "Incident"), (SELECT count(*) FROM "Alert"),
            COALESCE("incidentCounter", 0)::bigint, COALESCE("alertCounter", 0)::bigint
            FROM "Project" WHERE "_id" = '{PROJECT}'"#
    )))
    .fetch_one(pool)
    .await
}

/// `OwnerRuleAssignment.checkOwnersPickedOnCreate`, from `IncidentService.onBeforeCreate` and
/// `AlertService.onBeforeCreate`: an owner picked that the caller may not add refuses the
/// create before anything is saved or numbered - for want of the permission to add owners, or
/// where that permission reaches only the records the caller owns and the record is not one
/// its creator will own.
#[tokio::test]
async fn owners_a_caller_may_not_add_refuse_the_create() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let incident = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let alert = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
    let picked = json!({"ownerUsers": [USER_A]});
    let cases = [
        (
            "Incident",
            &incident,
            "CreateProjectIncident",
            "Incident",
            "You do not have permission to create incident user owners. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident User Owner.",
        ),
        (
            "Alert",
            &alert,
            "CreateAlert",
            "Alert",
            "You do not have permission to create alert user owners. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Alert Admin, Alert Member, Create Alert User Owner.",
        ),
    ];

    for (table_name, data, create, owner, expected_refusal) in cases {
        let before = records_and_numbers(&pool).await?;
        // One who may create the record but not add owners to it.
        let declarer = allowed(USER_A, create);
        assert_eq!(
            create_with_misc(&service, table_name, data.clone(), picked.clone(), declarer)
                .await
                .map(|_| ()),
            Err(DbError::NotAuthorized(expected_refusal.to_string())),
            "{table_name}"
        );

        // A key whose permission to add owners reaches only what it owns: it owns nothing it
        // creates.
        let mut add_owners = UserPermission::allow(format!("Create{owner}OwnerUser"))
            .with_scope(PermissionScope::Owned);
        add_owners.team_id = Some(TEAM.to_string());
        let grants = vec![UserPermission::allow(create), add_owners];
        let key = holding(None, grants.clone());
        assert_eq!(
            create_with_misc(&service, table_name, data.clone(), picked.clone(), key)
                .await
                .map(|_| ()),
            Err(DbError::NotAuthorized(format!(
                "Your access lets you add owners only to the {owner}s you or your teams own."
            ))),
            "{table_name}"
        );
        assert_eq!(records_and_numbers(&pool).await?, before, "{table_name}");

        // A person with the same grants is let through: what they create is one its creator
        // will own.
        let person = holding(Some(USER_A), grants);
        create_with_misc(&service, table_name, data.clone(), picked.clone(), person).await?;
    }
    Ok(())
}

/// The same, for a permission to add owners limited to labels: the record, not saved yet when its
/// owners are asked about, carries the labels it is created with. So the owners of one that
/// carries the label are added, and those of one that does not refuse its create.
#[tokio::test]
async fn owners_are_picked_by_the_labels_a_record_is_created_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1::uuid, 1, $2::uuid, 'Search', 'search', '#00FF00')"#,
    )
    .bind(UNUSED_LABEL)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let service = records(&pool)?;
    let picked = json!({"ownerUsers": [USER_A], "ownerTeams": [TEAM]});
    for (table_name, create, read, severity) in [
        (
            "Incident",
            "CreateProjectIncident",
            "ReadProjectIncident",
            json!({"incidentSeverityId": SEVERITY}),
        ),
        (
            "Alert",
            "CreateAlert",
            "ReadAlert",
            json!({"alertSeverityId": ALERT_SEVERITY}),
        ),
    ] {
        let labelled = |label: &str| {
            let mut data = severity.clone();
            data["title"] = json!("Checkout is down");
            data["labels"] = json!([label]);
            data
        };
        let declarer = || {
            let add = |kind: &str| {
                UserPermission::allow(format!("Create{table_name}Owner{kind}")).with_labels([LABEL])
            };
            let grants = vec![
                UserPermission::allow(create),
                UserPermission::allow(read),
                add("User"),
                add("Team"),
            ];
            // Not the person picked: the picked owners below are there because they were, and
            // the creator as the one who made it (Node's `autoOwnerOnCreate`, #14705).
            holding(Some(USER_B), grants)
        };
        let before = records_and_numbers(&pool).await?;
        let other = labelled(UNUSED_LABEL);
        assert_eq!(
            create_with_misc(&service, table_name, other, picked.clone(), declarer())
                .await
                .map(|_| ()),
            Err(DbError::NotAuthorized(format!(
                "Your access lets you create {table_name} User Owners only for records with one of these labels: Shop."
            ))),
            "{table_name}"
        );
        assert_eq!(records_and_numbers(&pool).await?, before, "{table_name}");

        let data = labelled(LABEL);
        let created =
            create_with_misc(&service, table_name, data, picked.clone(), declarer()).await?;
        let record = id(&created);
        let mut users = vec![USER_A.to_string(), USER_B.to_string()];
        users.sort();
        for (kind, owner_column, owners) in [
            ("User", "userId", users),
            ("Team", "teamId", vec![TEAM.to_string()]),
        ] {
            let owner_table = format!("{table_name}Owner{kind}");
            let record_column = format!("{}Id", table_name.to_lowercase());
            let sql = format!(
                r#"SELECT "{owner_column}"::text FROM "{owner_table}" WHERE "{record_column}" = $1::uuid ORDER BY 1"#
            );
            let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(&record)
                .fetch_all(&pool)
                .await?;
            assert_eq!(found, owners, "{owner_table}");
        }
    }
    Ok(())
}

/// What a create of an incident or an alert is refused with: no database to number it from, no
/// created state in its project, an episode written directly, no project at all.
#[tokio::test]
async fn incidents_and_alerts_are_refused_as_node_refuses_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let ada = member(USER_A);
    let incident = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let alert = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});

    let unnumbered = service(&pool)?;
    for (table_name, data) in [("Incident", incident.clone()), ("Alert", alert)] {
        match create(&unnumbered, table_name, data, &ada).await {
            Err(DbError::Database(message)) => assert_eq!(message, NO_POSTGRES_MESSAGE),
            other => return Err(format!("{table_name}: {other:?}").into()),
        }
    }

    let service = records(&pool)?;
    let root = InteractionProps::root();
    let elsewhere =
        json!({"projectId": ELSEWHERE, "title": "Down", "incidentSeverityId": ELSEWHERE_SEVERITY});
    assert_eq!(
        refusal(create(&service, "Incident", elsewhere, &root).await),
        "Created incident state not found for this project. Please add created incident state from settings."
    );
    let elsewhere = json!({"projectId": ELSEWHERE, "title": "Full", "alertSeverityId": ELSEWHERE_ALERT_SEVERITY});
    assert_eq!(
        refusal(create(&service, "Alert", elsewhere, &root).await),
        "Created alert state not found for this project. Please add created alert state from settings."
    );

    // A state of another project, as any record of another project.
    let mut elsewhere_state = incident.clone();
    elsewhere_state["currentIncidentStateId"] = json!(ELSEWHERE_STATE);
    let refused = refusal(create(&service, "Incident", elsewhere_state, &ada).await);
    assert!(
        refused.contains("references records that are not in this project"),
        "{refused}"
    );

    let mut in_episode = incident.clone();
    in_episode["incidentEpisodeId"] = json!(EPISODE);
    assert_eq!(
        refusal(create(&service, "Incident", in_episode, &root_in_project()).await),
        "incidentEpisodeId cannot be set directly. Add the incident to an episode, or remove it from one, through the episode's members (Incident Episode Member, /incident-episode-member): OneUptime sets the incident's episode from them."
    );
    assert_eq!(
        refusal(create(&service, "Incident", incident, &root).await),
        "ProjectId required to create incident."
    );
    Ok(())
}

/// The hooks of another crate that run before an alert's own: they give the alert its first
/// state, and make Ada an owner of it, before the alert's hooks get to either.
#[derive(Debug)]
struct WritesFirst;

#[async_trait]
impl ModelHooks for WritesFirst {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let root = root_in_project();
        let alert = id(&created);
        let state = created.get("currentAlertStateId").cloned();
        let row = json!({"alertId": alert, "alertStateId": state, "projectId": PROJECT});
        create(ctx.service, "AlertStateTimeline", row, &root).await?;
        let owner = json!({"alertId": alert, "userId": USER_A, "projectId": PROJECT});
        create(ctx.service, "AlertOwnerUser", owner, &root).await?;
        Ok(created)
    }
}

/// What a hook that ran first wrote is not written again: the alert's first state, and an
/// owner its create names.
#[tokio::test]
async fn what_a_hook_that_ran_first_wrote_is_not_written_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records_beneath(&pool, "Alert", Arc::new(WritesFirst))?;
    let data =
        json!({"projectId": PROJECT, "title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
    let misc = json!({"ownerUsers": [USER_A], "notifyOwners": true});
    let root = InteractionProps::root();
    let created = create_with_misc(&service, "Alert", data, misc, root).await?;
    let alert = id(&created);

    let timeline = alert_timeline(&pool, &alert).await?;
    let states: Vec<&str> = timeline.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(states, [ALERT_CREATED]);
    let owners: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "AlertOwnerUser" WHERE "alertId" = $1::uuid"#,
    )
    .bind(&alert)
    .fetch_all(&pool)
    .await?;
    assert_eq!(owners, [USER_A]);
    Ok(())
}

/// `IncidentService.assertCallerCanPickStatusPagesOnCreate`: the status pages a signed-in
/// declarer picks must be pages they can read, but for the pages of an incident template they
/// can read. A refused pick saves and numbers nothing; OneUptime picks any page. One who reads
/// status pages on some labels names no other page at all - a template's included: it is
/// refused like a page that does not exist before the hooks run, as every record a write names
/// that its writer may not read is (Node's `checkNamedLists`). The template's pages are for one
/// who reads no status page, whose pick is held to the project there.
#[tokio::test]
async fn the_status_pages_a_declarer_picks_are_pages_they_can_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let statements = [
        format!(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ('{LABELLED_PAGE}', 1, '{PROJECT}', 'Shop', 'shop'), ('{TEMPLATE_PAGE}', 1, '{PROJECT}', 'Database', 'database')"#
        ),
        format!(
            r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ('{LABELLED_PAGE}', '{LABEL}')"#
        ),
        format!(
            r#"INSERT INTO "IncidentTemplateStatusPage" ("incidentTemplateId", "statusPageId") VALUES ('{TEMPLATE}', '{TEMPLATE_PAGE}')"#
        ),
        format!(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ('{UNUSED_LABEL}', 1, '{PROJECT}', 'Unused', 'unused', '#000000')"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = records(&pool)?;
    let picking = |pages: Value| json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY, "statusPages": pages});
    // One who declares incidents, reads the status pages labelled `LABEL` when `shop_pages`, and
    // holds `templates`.
    let declarer = |shop_pages: bool, templates: Option<UserPermission>| {
        let mut grants = vec![UserPermission::allow("CreateProjectIncident")];
        if shop_pages {
            let mut read = UserPermission::allow("ReadProjectStatusPage");
            read.label_ids = vec![LABEL.to_string()];
            grants.push(read);
        }
        grants.extend(templates);
        holding(Some(USER_A), grants)
    };
    let reads_templates = || Some(UserPermission::allow("ReadIncidentTemplate"));
    let reads_shop_pages = declarer(true, reads_templates());
    let reads_no_page = declarer(false, reads_templates());
    let mut unused_label = UserPermission::allow("ReadIncidentTemplate");
    unused_label.label_ids = vec![UNUSED_LABEL.to_string()];
    let unreadable = Err(DbError::NotAuthorized(unreadable_status_pages_message(
        "incident",
    )));

    // Pages they can read and none at all; for one who reads no status page, a template's page.
    for (pages, props) in [
        (json!([{"_id": LABELLED_PAGE}]), &reads_shop_pages),
        (json!([]), &reads_shop_pages),
        (json!([{"_id": TEMPLATE_PAGE}]), &reads_no_page),
    ] {
        create(&service, "Incident", picking(pages), props).await?;
    }
    let before = records_and_numbers(&pool).await?;
    // One who reads the pages of some labels names no other, a template's page included.
    for page in [STATUS_PAGE, TEMPLATE_PAGE] {
        let refused = create(
            &service,
            "Incident",
            picking(json!([{"_id": page}])),
            &reads_shop_pages,
        )
        .await;
        let not_theirs = format!("This incident references records that are not in this project: Status Pages \"{page}\". Please pick values from this project and try again.");
        assert_eq!(refused.map(drop), Err(DbError::BadData(not_theirs)));
    }
    // One who reads no status page picks no page but a template's they can read: refused, whether
    // they read the template it is on or not, or read templates at all.
    let cases = [
        (STATUS_PAGE, reads_no_page.clone()),
        (TEMPLATE_PAGE, declarer(false, Some(unused_label))),
        (TEMPLATE_PAGE, declarer(false, None)),
    ];
    for (page, props) in cases {
        let refused = create(
            &service,
            "Incident",
            picking(json!([{"_id": page}])),
            &props,
        )
        .await;
        assert_eq!(refused.map(drop), unreadable);
    }
    assert_eq!(records_and_numbers(&pool).await?, before);
    // OneUptime picks any page.
    let any = picking(json!([{"_id": STATUS_PAGE}]));
    create(&service, "Incident", any, &root_in_project()).await?;
    Ok(())
}

/// Wave 1 handoff (#14245): `Incident`'s record hook takes over the base hook's
/// `on_before_create` step so template defaults are applied first and then validated by
/// `ou_model_hooks::service_references::check_create_for_table` before burning an incident
/// number. A template referencing another project's severity is refused without incrementing
/// `incidentCounter`.
#[tokio::test]
async fn incident_template_cross_project_reference_is_refused_before_numbering() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let bad_template = "c9c9c9c9-0009-4000-8000-000000000009";
    sqlx::query(
        r#"INSERT INTO "IncidentTemplate" ("_id", "version", "projectId", "templateName", "templateDescription", "slug", "title", "incidentSeverityId")
           VALUES ($1::uuid, 1, $2::uuid, 'Bad template', 'Template with foreign severity', 'bad-template', 'From template', $3::uuid)"#,
    )
    .bind(bad_template)
    .bind(PROJECT)
    .bind(ELSEWHERE_SEVERITY)
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    register_service_reference_hooks(&mut hooks)?;
    let mut deps = IncidentsHookDeps::default();
    deps.postgres = Some(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );

    let before = records_and_numbers(&pool).await?;
    let payload = json!({
        "projectId": PROJECT,
        "createdIncidentTemplateId": bad_template,
    });
    let err = create(&service, "Incident", payload, &root_in_project())
        .await
        .err()
        .ok_or("expected template cross-project severity to be rejected")?;
    assert!(
        matches!(err, DbError::BadData(ref msg) if msg.contains("not in this project")),
        "expected cross-project reference error, got: {err:?}"
    );
    assert_eq!(
        records_and_numbers(&pool).await?,
        before,
        "refused create must not burn an incident number"
    );

    // Same layered hook registry succeeds when template references belong to the project.
    let ok_payload = json!({
        "projectId": PROJECT,
        "createdIncidentTemplateId": TEMPLATE,
    });
    let created = create(&service, "Incident", ok_payload, &root_in_project()).await?;
    assert_eq!(created.get("incidentNumber"), Some(&json!(40)));
    Ok(())
}

/// `#14332`: Incident creation validates `alertIdsToLink` / `acknowledgeAlertsToLink` /
/// `carryOverAlertOwners` in `on_before_create` (without burning incident numbers on
/// refusal) and executes alert linking, owner carry-over, and alert acknowledgement in
/// `on_create_success`.
#[test]
fn incident_create_alert_links_validation_and_ack_carry_over() -> TestResult {
    crate::common::on_a_deep_stack(incident_create_alert_links)
}

async fn incident_create_alert_links() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;

    // Seed an unacknowledged Alert with a user owner and team owner.
    let alert_row = create(
        &service,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "High error rate on checkout",
            "alertSeverityId": ALERT_SEVERITY,
        }),
        &root_in_project(),
    )
    .await?;
    let alert_id = id(&alert_row);
    sqlx::query(
        r#"INSERT INTO "AlertOwnerUser" ("_id", "version", "projectId", "alertId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(&alert_id)
    .bind(USER_A)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerTeam" ("_id", "version", "projectId", "alertId", "teamId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(&alert_id)
    .bind(TEAM)
    .execute(&pool)
    .await?;

    let base_incident = || {
        json!({
            "projectId": PROJECT,
            "title": "Checkout incident from alert",
            "incidentSeverityId": SEVERITY,
        })
    };
    let before = records_and_numbers(&pool).await?;

    // Validation refusals must not burn an incident number.
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "alertIdsToLink": "not-an-array" }),
                root_in_project(),
            )
            .await
        ),
        "alertIdsToLink must be an array of alert ids."
    );
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "alertIdsToLink": [] }),
                root_in_project(),
            )
            .await
        ),
        "Please select at least one alert to link to the incident."
    );
    let too_many: Vec<String> = (0..51).map(|_| Uuid::new_v4().to_string()).collect();
    let cap_msg = refusal(
        create_with_misc(
            &service,
            "Incident",
            base_incident(),
            json!({ "alertIdsToLink": too_many }),
            root_in_project(),
        )
        .await,
    );
    assert!(
        cap_msg.contains("at most 50 alerts"),
        "expected 50-alert cap refusal, got: {cap_msg}"
    );
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "alertIdsToLink": ["not-a-uuid"] }),
                root_in_project(),
            )
            .await
        ),
        "alertIdsToLink must only contain alert ids."
    );
    assert_eq!(
        refusal(
            create_with_misc(
                &service,
                "Incident",
                base_incident(),
                json!({ "acknowledgeAlertsToLink": true }),
                root_in_project(),
            )
            .await
        ),
        "acknowledgeAlertsToLink requires alertIdsToLink."
    );

    // Caller without CreateAlertStateTimeline permission cannot acknowledge alerts on declare.
    let no_ack_props = holding(
        Some(USER_A),
        vec![
            UserPermission::allow("IncidentMember"),
            UserPermission::allow("AlertViewer"),
        ],
    );
    let denied = create_with_misc(
        &service,
        "Incident",
        base_incident(),
        json!({
            "alertIdsToLink": [&alert_id],
            "acknowledgeAlertsToLink": true,
        }),
        no_ack_props,
    )
    .await;
    assert!(
        matches!(&denied, Err(DbError::BadData(why)) if why.contains("permission to acknowledge")),
        "expected a refusal when caller lacks CreateAlertStateTimeline, got: {denied:?}"
    );
    assert_eq!(
        records_and_numbers(&pool).await?,
        before,
        "refused creates must not burn an incident number"
    );

    // Happy path: link alert, carry over user & team owners, and acknowledge alert.
    let created = create_with_misc(
        &service,
        "Incident",
        base_incident(),
        json!({
            "alertIdsToLink": [&alert_id],
            "acknowledgeAlertsToLink": true,
            "carryOverAlertOwners": true,
        }),
        root_in_project(),
    )
    .await?;
    let incident_id = id(&created);
    assert_eq!(created.get("incidentNumber"), Some(&json!(40)));

    let link_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentAlert" WHERE "incidentId" = $1::uuid AND "alertId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&incident_id)
    .bind(&alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(link_count, 1, "IncidentAlert link row must be created");

    let user_owner_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerUser" WHERE "incidentId" = $1::uuid AND "userId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&incident_id)
    .bind(USER_A)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        user_owner_count, 1,
        "AlertOwnerUser must carry over to IncidentOwnerUser"
    );

    let team_owner_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerTeam" WHERE "incidentId" = $1::uuid AND "teamId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&incident_id)
    .bind(TEAM)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        team_owner_count, 1,
        "AlertOwnerTeam must carry over to IncidentOwnerTeam"
    );

    // It is acknowledged behind the request.
    ou_domain_incidents::on_their_way::finish().await;
    let alert_state = column(&pool, "Alert", "currentAlertStateId", &alert_id).await?;
    assert_eq!(
        alert_state.as_deref(),
        Some(ALERT_ACKNOWLEDGED),
        "linked alert must be moved to Acknowledged state"
    );

    let ack_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid AND "alertStateId" = $2::uuid AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(&alert_id)
    .bind(ALERT_ACKNOWLEDGED)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(
        ack_cause.as_deref(),
        Some("Acknowledged because Incident INC-40 was declared from this alert."),
        "expected declaration cause on AlertStateTimeline"
    );
    Ok(())
}
