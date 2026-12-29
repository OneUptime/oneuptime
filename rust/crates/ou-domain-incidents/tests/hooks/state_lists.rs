//! The hooks of a project's state, severity and postmortem status lists, through a real
//! `PgService` on Node's baseline, with the words and results Node's `IncidentStateService`,
//! `AlertStateService`, `IncidentSeverityService`, `AlertSeverityService` and
//! `IncidentPostmortemStatusService` give.

use crate::common::{database, member, row, service_with, TestResult, PROJECT, USER_A};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{parse_list_changes, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const IDENTIFIED: &str = "c1000000-0000-4000-8000-000000000001";
const INVESTIGATING: &str = "c1000000-0000-4000-8000-000000000002";
const ACKNOWLEDGED: &str = "c1000000-0000-4000-8000-000000000003";
const RESOLVED: &str = "c1000000-0000-4000-8000-000000000004";
const POSTMORTEM: &str = "c1000000-0000-4000-8000-000000000005";
const ALERT_CREATED: &str = "c2000000-0000-4000-8000-000000000001";
const ALERT_ACKNOWLEDGED: &str = "c2000000-0000-4000-8000-000000000002";
const ALERT_RESOLVED: &str = "c2000000-0000-4000-8000-000000000003";
const NOT_STARTED: &str = "c3000000-0000-4000-8000-000000000001";
const DRAFT: &str = "c3000000-0000-4000-8000-000000000002";
const COMPLETED: &str = "c3000000-0000-4000-8000-000000000003";
const CRITICAL: &str = "c4000000-0000-4000-8000-000000000001";
const MAJOR: &str = "c4000000-0000-4000-8000-000000000002";
const RETIRED: &str = "c4000000-0000-4000-8000-000000000003";
const ALERT_CRITICAL: &str = "c5000000-0000-4000-8000-000000000001";
const TEAM: &str = "c6000000-0000-4000-8000-000000000001";
/// A rule for Critical incidents alone.
const CRITICAL_ONLY: &str = "c7000000-0000-4000-8000-000000000001";
/// Another, with the same options.
const CRITICAL_ONLY_TOO: &str = "c7000000-0000-4000-8000-000000000002";
/// One for Critical and Major incidents.
const CRITICAL_AND_MAJOR: &str = "c7000000-0000-4000-8000-000000000003";
/// One for Critical incidents that a delete paused and marked before.
const PAUSED_AND_MARKED: &str = "c7000000-0000-4000-8000-000000000004";
/// One for Critical alerts.
const ALERT_RULE: &str = "c7000000-0000-4000-8000-000000000005";
/// One for Critical incidents, whose options hold nothing.
const NO_OPTIONS: &str = "c7000000-0000-4000-8000-000000000006";

/// The project's lists: Node's built-in incident states with one of the project's own between
/// them and a "Postmortem" after them, the alert states, the postmortem statuses, two live
/// incident severities and an archived one, one alert severity - and the team compliance rules
/// scoped to them.
async fn seed(pool: &PgPool) -> TestResult {
    let statements = [
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
            ('{IDENTIFIED}', 1, '{PROJECT}', 'Identified', 'identified', '#FF0000', 1, true, false, false),
            ('{INVESTIGATING}', 1, '{PROJECT}', 'Investigating', 'investigating', '#FF0000', 2, false, false, false),
            ('{ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', 'acknowledged', '#FF0000', 3, false, true, false),
            ('{RESOLVED}', 1, '{PROJECT}', 'Resolved', 'resolved', '#00FF00', 4, false, false, true),
            ('{POSTMORTEM}', 1, '{PROJECT}', 'Postmortem', 'postmortem', '#00FF00', 5, false, false, false)"#
        ),
        format!(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
            ('{ALERT_CREATED}', 1, '{PROJECT}', 'Created', '#FF0000', 1, true, false, false),
            ('{ALERT_ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', '#FF0000', 2, false, true, false),
            ('{ALERT_RESOLVED}', 1, '{PROJECT}', 'Resolved', '#00FF00', 3, false, false, true)"#
        ),
        format!(
            r#"INSERT INTO "IncidentPostmortemStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNotStartedStatus", "isDraftStatus", "isCompletedStatus") VALUES
            ('{NOT_STARTED}', 1, '{PROJECT}', 'Not Started', 'not-started', '#999999', 1, true, false, false),
            ('{DRAFT}', 1, '{PROJECT}', 'Draft', 'draft', '#999999', 2, false, true, false),
            ('{COMPLETED}', 1, '{PROJECT}', 'Completed', 'completed', '#00FF00', 3, false, false, true)"#
        ),
        format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived") VALUES
            ('{CRITICAL}', 1, '{PROJECT}', 'Critical', 'critical', '#FF0000', 1, false),
            ('{MAJOR}', 1, '{PROJECT}', 'Major', 'major', '#FFAA00', 2, false),
            ('{RETIRED}', 1, '{PROJECT}', 'Retired', 'retired', '#999999', 3, true)"#
        ),
        format!(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
            ('{ALERT_CRITICAL}', 1, '{PROJECT}', 'Critical', 'critical', '#FF0000', 1)"#
        ),
        format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ('{TEAM}', 1, '{PROJECT}', 'Ops', 'ops')"#
        ),
        format!(
            r#"INSERT INTO "TeamComplianceSetting" ("_id", "version", "projectId", "teamId", "ruleType", "enabled", "options") VALUES
            ('{CRITICAL_ONLY}', 1, '{PROJECT}', '{TEAM}', 'HasIncidentOnCallRules', true, '{{"notificationChannels": ["Call"]}}'),
            ('{CRITICAL_ONLY_TOO}', 1, '{PROJECT}', '{TEAM}', 'HasIncidentEpisodeOnCallRules', true, '{{"notificationChannels": ["Call"]}}'),
            ('{CRITICAL_AND_MAJOR}', 1, '{PROJECT}', '{TEAM}', 'HasIncidentOnCallRules', true, '{{"notificationChannels": ["SMS"]}}'),
            ('{PAUSED_AND_MARKED}', 1, '{PROJECT}', '{TEAM}', 'HasIncidentOnCallRules', false, '{{"severitiesDeleted": true}}'),
            ('{ALERT_RULE}', 1, '{PROJECT}', '{TEAM}', 'HasAlertOnCallRules', true, '{{}}'),
            ('{NO_OPTIONS}', 1, '{PROJECT}', '{TEAM}', 'HasIncidentOnCallRules', true, NULL)"#
        ),
        format!(
            r#"INSERT INTO "TeamComplianceSettingIncidentSeverity" ("teamComplianceSettingId", "incidentSeverityId") VALUES
            ('{CRITICAL_ONLY}', '{CRITICAL}'), ('{CRITICAL_ONLY_TOO}', '{CRITICAL}'),
            ('{CRITICAL_AND_MAJOR}', '{CRITICAL}'), ('{CRITICAL_AND_MAJOR}', '{MAJOR}'),
            ('{PAUSED_AND_MARKED}', '{CRITICAL}'), ('{NO_OPTIONS}', '{CRITICAL}')"#
        ),
        format!(
            r#"INSERT INTO "TeamComplianceSettingAlertSeverity" ("teamComplianceSettingId", "alertSeverityId") VALUES ('{ALERT_RULE}', '{ALERT_CRITICAL}')"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A `PgService` running this crate's hooks, with the database their own statements run in.
fn lists(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    service_with(
        pool,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )
}

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(name.to_string()))
}

async fn create(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let created = service
        .create(table(table_name)?, row(data), props, vec![])
        .await?
        .record;
    Ok(created["_id"].as_str().unwrap_or_default().to_string())
}

async fn update(
    service: &PgService,
    table_name: &str,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let id = Uuid::parse_str(id).map_err(|error| DbError::BadData(error.to_string()))?;
    service
        .update_one_by_id(table(table_name)?, id, row(data), None, props)
        .await
}

async fn delete(
    service: &PgService,
    table_name: &str,
    query: Value,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let delete_by = DeleteBy::new(row(query), props.clone());
    service.delete_by(table(table_name)?, delete_by).await
}

/// Takes a row's mark off as no caller can, for what a list without one of its kind is held to.
async fn take_mark_off(
    pool: &PgPool,
    table_name: &str,
    id: &str,
    flag: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table_name}" SET "{flag}" = false WHERE "_id" = '{id}'"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// The names of `table_name`'s rows in the project that are not deleted, by their place.
async fn names_in_order(
    pool: &PgPool,
    table_name: &str,
) -> Result<Vec<(String, i16)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "name", "order" FROM "{table_name}" WHERE "projectId" = '{PROJECT}' AND "deletedAt" IS NULL ORDER BY "order", "name""#
    )))
    .fetch_all(pool)
    .await
}

fn named(rows: &[(&str, i16)]) -> Vec<(String, i16)> {
    rows.iter()
        .map(|(name, order)| ((*name).to_string(), *order))
        .collect()
}

/// `StateOrderGuard.beforeCreate`, then `ArchivableValueGuard.beforeCreate`: a state, or a
/// postmortem status, created without a place goes just above the last built-in one - the
/// resolved state, the completed status - and the rows from there down step aside for it.
#[tokio::test]
async fn a_row_created_without_a_place_goes_just_above_the_end_of_its_path() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);

    let data = json!({"name": "Monitoring", "slug": "monitoring", "color": "#0000FF", "projectId": PROJECT});
    create(&service, "IncidentState", data, &ada).await?;
    assert_eq!(
        names_in_order(&pool, "IncidentState").await?,
        named(&[
            ("Identified", 1),
            ("Investigating", 2),
            ("Acknowledged", 3),
            ("Monitoring", 4),
            ("Resolved", 5),
            ("Postmortem", 6),
        ])
    );

    let data = json!({"name": "Verifying", "color": "#0000FF", "projectId": PROJECT});
    create(&service, "AlertState", data, &ada).await?;
    assert_eq!(
        names_in_order(&pool, "AlertState").await?,
        named(&[
            ("Created", 1),
            ("Acknowledged", 2),
            ("Verifying", 3),
            ("Resolved", 4),
        ])
    );

    let data =
        json!({"name": "In Review", "slug": "in-review", "color": "#0000FF", "projectId": PROJECT});
    create(&service, "IncidentPostmortemStatus", data, &ada).await?;
    assert_eq!(
        names_in_order(&pool, "IncidentPostmortemStatus").await?,
        named(&[
            ("Not Started", 1),
            ("Draft", 2),
            ("In Review", 3),
            ("Completed", 4),
        ])
    );

    // A row created with a place keeps it, and moves no other row.
    let data = json!({"name": "Triaged", "slug": "triaged", "color": "#0000FF", "projectId": PROJECT, "order": 2});
    create(&service, "IncidentState", data, &ada).await?;
    let orders = names_in_order(&pool, "IncidentState").await?;
    assert!(orders.contains(&("Triaged".to_string(), 2)), "{orders:?}");
    assert!(
        orders.contains(&("Investigating".to_string(), 2)),
        "{orders:?}"
    );
    Ok(())
}

/// A signed-in create, update or move that would put the built-in states out of order is
/// refused, in Node's words; OneUptime's own write is trusted.
#[tokio::test]
async fn a_signed_in_write_keeps_the_built_in_rows_in_order() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);

    let closed = json!({"name": "Closed", "slug": "closed", "color": "#00FF00", "projectId": PROJECT, "order": 1, "isResolvedState": true});
    take_mark_off(&pool, "IncidentState", RESOLVED, "isResolvedState").await?;
    assert_eq!(
        create(&service, "IncidentState", closed.clone(), &ada).await,
        Err(DbError::BadData(
            "Incidents only ever move down this list, so the resolved state (\"Closed\") has to stay below the created state (\"Identified\").".to_string()
        ))
    );
    create(&service, "IncidentState", closed, &InteractionProps::root()).await?;

    assert_eq!(
        update(&service, "AlertState", ALERT_RESOLVED, json!({"order": 2}), &ada).await,
        Err(DbError::BadData(
            "Alerts only ever move down this list, so the resolved state (\"Resolved\") has to stay below the acknowledged state (\"Acknowledged\")."
                .to_string()
        ))
    );

    let place_of = Uuid::parse_str(NOT_STARTED)?;
    let completed = Uuid::parse_str(COMPLETED)?;
    let postmortems = table("IncidentPostmortemStatus")?;
    assert_eq!(
        service
            .move_in_list(postmortems, completed, place_of, &ada)
            .await
            .map(|_| ()),
        Err(DbError::BadData(
            "A postmortem is started, drafted and then completed, so the completed status (\"Completed\") has to stay below the not started status (\"Not Started\")."
                .to_string()
        ))
    );

    // A severity has no built-in rows: any place is one it may take.
    update(
        &service,
        "IncidentSeverity",
        MAJOR,
        json!({"order": 1}),
        &ada,
    )
    .await?;
    let severities = table("IncidentSeverity")?;
    let critical = Uuid::parse_str(CRITICAL)?;
    let major = Uuid::parse_str(MAJOR)?;
    service
        .move_in_list(severities, critical, major, &ada)
        .await?;
    Ok(())
}

/// A delete names the row it deletes unless it is OneUptime's, and a project keeps one row
/// of each built-in kind; another row may go.
#[tokio::test]
async fn a_delete_names_its_row_and_leaves_one_of_each_built_in() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);

    // Add a second alert severity so every table has multiple rows matching an unscoped delete
    // (a single-row match is pinned to its _id by keepRowsCallerMayWrite before hooks run).
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
        ('c5000000-0000-4000-8000-000000000002', 1, '{PROJECT}', 'Warning', 'warning', '#FFAA00', 2)"#
    )))
    .execute(&pool)
    .await?;

    let refusals = [
        ("IncidentState", "incident states"),
        ("AlertState", "alert states"),
        ("IncidentPostmortemStatus", "postmortem statuses"),
        ("IncidentSeverity", "incident severities"),
        ("AlertSeverity", "alert severities"),
    ];
    for (table_name, plural) in refusals {
        assert_eq!(
            delete(&service, table_name, json!({}), &ada).await,
            Err(DbError::BadData(format!(
                "_id should be present when deleting {plural}. Please try the delete with objectId"
            ))),
            "{table_name}"
        );
    }

    assert_eq!(
        delete(&service, "IncidentState", json!({"_id": RESOLVED}), &ada).await,
        Err(DbError::BadData(
            "\"Resolved\" is the resolved state of this project, and incidents need one. It can be renamed, but not deleted.".to_string()
        ))
    );
    assert_eq!(
        delete(&service, "IncidentPostmortemStatus", json!({"_id": DRAFT}), &ada).await,
        Err(DbError::BadData(
            "\"Draft\" is the draft status of this project, and postmortems need one. It can be renamed, but not deleted.".to_string()
        ))
    );
    assert_eq!(
        delete(
            &service,
            "IncidentState",
            json!({"_id": INVESTIGATING}),
            &ada
        )
        .await,
        Ok(1)
    );
    // A severity no compliance rule names goes, pausing nothing.
    let before = rules(&pool).await?;
    assert_eq!(
        delete(&service, "IncidentSeverity", json!({"_id": RETIRED}), &ada).await,
        Ok(1)
    );
    assert_eq!(rules(&pool).await?, before);

    // OneUptime's own delete names what it likes.
    let root = InteractionProps::root();
    assert_eq!(
        delete(&service, "AlertState", json!({"name": "Resolved"}), &root).await,
        Ok(1)
    );
    Ok(())
}

/// `ArchivableValueGuard`: a built-in row is never archived, a project keeps one live
/// severity, and a name an archived value has is answered with where to unarchive it.
#[tokio::test]
async fn a_value_is_archived_only_as_node_lets_it_be() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);

    let archive = json!({"isArchived": true});
    assert_eq!(
        update(&service, "IncidentState", RESOLVED, archive.clone(), &ada).await,
        Err(DbError::BadData(
            "\"Resolved\": Resolving an incident moves it to this state, so it can't be archived."
                .to_string()
        ))
    );
    assert_eq!(
        update(
            &service,
            "AlertSeverity",
            ALERT_CRITICAL,
            archive.clone(),
            &ada
        )
        .await,
        Err(DbError::BadData(
            "Every new alert needs a severity, so keep at least one that is not archived."
                .to_string()
        ))
    );
    update(&service, "IncidentSeverity", MAJOR, archive, &ada).await?;

    let namesake = json!({"name": " retired ", "slug": "retired-again", "color": "#999999", "projectId": PROJECT});
    match create(&service, "IncidentSeverity", namesake, &ada).await {
        Err(DbError::NameTaken { message, .. }) => assert_eq!(
            message,
            "An archived incident severity is already called \"retired\". Unarchive it in Incidents > Settings > States & Severities > Incident Severity, or choose another name."
        ),
        other => return Err(format!("{other:?}").into()),
    }
    let archived_built_in = json!({"name": "Gone", "slug": "gone", "color": "#999999", "projectId": PROJECT, "isArchived": true, "isNotStartedStatus": true, "order": 1});
    let postmortem_status = "IncidentPostmortemStatus";
    take_mark_off(&pool, postmortem_status, NOT_STARTED, "isNotStartedStatus").await?;
    assert_eq!(
        create(&service, postmortem_status, archived_built_in, &ada).await,
        Err(DbError::BadData(
            "\"Gone\": A new incident's postmortem starts in this status, so it can't be archived."
                .to_string()
        ))
    );
    Ok(())
}

/// The labels a state is only for, by name.
async fn only_for(
    pool: &PgPool,
    table_name: &str,
    column: &str,
    id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT label."name" FROM "{table_name}OnlyForLabel" held
           JOIN "Label" label ON label."_id" = held."labelId"
           WHERE held."{column}" = '{id}' ORDER BY label."name""#
    )))
    .fetch_all(pool)
    .await
}

/// A state of the project's own is kept to the labels it is given, whole or by entry, and to none
/// once they are gone. The states OneUptime moves records into are for every record: labels on one
/// are refused, with why.
#[tokio::test]
async fn a_state_of_the_projects_own_is_kept_to_labels_and_a_built_in_one_is_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);
    let label = |name: &str| json!({"name": name, "color": "#0000FF", "projectId": PROJECT});
    let ssl = create(&service, "Label", label("SSL"), &ada).await?;
    let cdn = create(&service, "Label", label("CDN"), &ada).await?;

    for (table_name, column, built_ins, record) in [
        (
            "IncidentState",
            "incidentStateId",
            [
                (IDENTIFIED, "Identified"),
                (ACKNOWLEDGED, "Acknowledged"),
                (RESOLVED, "Resolved"),
            ],
            "incident",
        ),
        (
            "AlertState",
            "alertStateId",
            [
                (ALERT_CREATED, "Created"),
                (ALERT_ACKNOWLEDGED, "Acknowledged"),
                (ALERT_RESOLVED, "Resolved"),
            ],
            "alert",
        ),
    ] {
        let refusal = |name: &str| {
            DbError::BadData(format!(
                "\"{name}\" is offered on every {record}, because OneUptime moves {record}s into it by itself. Only a state of your own can be for some labels alone: leave onlyForLabels empty here."
            ))
        };
        let own = json!({"name": "CSR sent", "slug": "csr-sent", "color": "#0000FF", "projectId": PROJECT, "onlyForLabels": [ssl]});
        let own = create(&service, table_name, own, &ada).await?;
        assert_eq!(only_for(&pool, table_name, column, &own).await?, ["SSL"]);

        for (id, name) in built_ins {
            let labels = json!({"onlyForLabels": [ssl]});
            assert_eq!(
                update(&service, table_name, id, labels.clone(), &ada).await,
                Err(refusal(name))
            );
            // An entry at a time is no way around it.
            let entry = json!({"addToList": labels});
            let entries = parse_list_changes(table(table_name)?, &row(entry), None)?;
            let added = service.update_one_by_id(
                table(table_name)?,
                Uuid::parse_str(id)?,
                row(json!({})),
                entries,
                &ada,
            );
            assert_eq!(added.await, Err(refusal(name)));
            // None is what it has.
            update(&service, table_name, id, json!({"onlyForLabels": []}), &ada).await?;
            let none: [&str; 0] = [];
            assert_eq!(only_for(&pool, table_name, column, id).await?, none);
        }

        // A second label, by entry, and the first taken off whole.
        let entry = json!({"addToList": {"onlyForLabels": [cdn]}});
        let entries = parse_list_changes(table(table_name)?, &row(entry), None)?;
        let own_id = Uuid::parse_str(&own)?;
        service
            .update_one_by_id(table(table_name)?, own_id, row(json!({})), entries, &ada)
            .await?;
        assert_eq!(
            only_for(&pool, table_name, column, &own).await?,
            ["CDN", "SSL"]
        );
        update(
            &service,
            table_name,
            &own,
            json!({"onlyForLabels": [cdn]}),
            &ada,
        )
        .await?;
        assert_eq!(only_for(&pool, table_name, column, &own).await?, ["CDN"]);
    }

    // A label that is deleted is off both states, which are for every record again.
    delete(&service, "Label", json!({"_id": cdn}), &ada).await?;
    let left: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "IncidentStateOnlyForLabel")
                + (SELECT COUNT(*) FROM "AlertStateOnlyForLabel")"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 0);
    Ok(())
}

/// A new built-in state is not kept to labels either, and a state's labels are its project's own.
#[tokio::test]
async fn a_state_is_created_with_labels_of_its_project_alone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);
    let ssl = json!({"name": "SSL", "color": "#0000FF", "projectId": PROJECT});
    let ssl = create(&service, "Label", ssl, &ada).await?;

    take_mark_off(&pool, "AlertState", ALERT_RESOLVED, "isResolvedState").await?;
    let closed = json!({"name": "Closed", "color": "#00FF00", "projectId": PROJECT, "order": 9, "isResolvedState": true, "onlyForLabels": [ssl]});
    assert_eq!(
        create(&service, "AlertState", closed, &ada).await,
        Err(DbError::BadData(
            "\"Closed\" is offered on every alert, because OneUptime moves alerts into it by itself. Only a state of your own can be for some labels alone: leave onlyForLabels empty here."
                .to_string()
        ))
    );

    let elsewhere = Uuid::new_v4();
    let statement = format!(
        r#"WITH project AS (INSERT INTO "Project" ("_id", "version", "name", "slug")
                            VALUES ('{elsewhere}', 1, 'Elsewhere', 'elsewhere') RETURNING "_id")
           INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           SELECT '{elsewhere}', 1, "_id", 'Theirs', 'theirs', '#000000' FROM project"#
    );
    sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
        .execute(&pool)
        .await?;
    let theirs = json!({"name": "CSR sent", "color": "#0000FF", "projectId": PROJECT, "onlyForLabels": [elsewhere]});
    match create(&service, "AlertState", theirs, &ada).await {
        Err(DbError::BadData(message)) => assert!(
            message.contains(&format!("Only for Labels \"{elsewhere}\"")),
            "{message}"
        ),
        other => return Err(format!("{other:?}").into()),
    }
    Ok(())
}

/// What is left of the compliance rules: each one's enabled flag and options.
async fn rules(pool: &PgPool) -> Result<Vec<(String, bool, Option<Value>, i32)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "_id"::text, "enabled", "options"::jsonb, "version" FROM "TeamComplianceSetting" ORDER BY "_id""#,
    )
    .fetch_all(pool)
    .await
}

/// `TeamComplianceSettingService.getRulesScopedToAnyOf` and `pauseRulesLeftWithoutSeverities`:
/// a severity delete pauses and marks the rules it leaves with no severity of their kind, each
/// keeping its options; a rule with another severity left, a rule of the other kind, and one
/// paused and marked before, are left as they are.
#[tokio::test]
async fn a_severity_delete_pauses_the_rules_it_leaves_scoped_to_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);
    let before = rules(&pool).await?;

    // Critical goes with Retired, which no rule names.
    let critical_and_retired = json!({"_id": {"_type": "Includes", "value": [CRITICAL, RETIRED]}});
    assert_eq!(
        delete(&service, "IncidentSeverity", critical_and_retired, &ada).await,
        Ok(2)
    );
    let after = rules(&pool).await?;
    let call = json!({"notificationChannels": ["Call"], "severitiesDeleted": true});
    let expected = [
        (CRITICAL_ONLY, false, Some(call.clone())),
        (CRITICAL_ONLY_TOO, false, Some(call)),
        (
            CRITICAL_AND_MAJOR,
            true,
            Some(json!({"notificationChannels": ["SMS"]})),
        ),
        (
            PAUSED_AND_MARKED,
            false,
            Some(json!({"severitiesDeleted": true})),
        ),
        (ALERT_RULE, true, Some(json!({}))),
        (NO_OPTIONS, false, Some(json!({"severitiesDeleted": true}))),
    ];
    for (id, enabled, options) in expected {
        let found = after
            .iter()
            .find(|(rule, ..)| rule == id)
            .ok_or_else(|| format!("no rule {id}"))?;
        assert_eq!((found.1, &found.2), (enabled, &options), "{id}");
    }
    // The rules left as they were are not written again.
    for id in [CRITICAL_AND_MAJOR, PAUSED_AND_MARKED, ALERT_RULE] {
        let version = |rows: &[(String, bool, Option<Value>, i32)]| {
            rows.iter().find(|(rule, ..)| rule == id).map(|row| row.3)
        };
        assert_eq!(version(&after), version(&before), "{id}");
    }

    // Two severities deleted together: a rule scoped to both is left with neither.
    delete(
        &service,
        "IncidentSeverity",
        json!({"_id": MAJOR}),
        &InteractionProps::root(),
    )
    .await?;
    let paused = rules(&pool).await?;
    let found = paused
        .iter()
        .find(|(rule, ..)| rule == CRITICAL_AND_MAJOR)
        .map(|row| (row.1, row.2.clone()));
    assert_eq!(
        found,
        Some((
            false,
            Some(json!({"notificationChannels": ["SMS"], "severitiesDeleted": true}))
        ))
    );

    let alert_delete = json!({"_id": {"_type": "Includes", "value": [ALERT_CRITICAL]}});
    delete(&service, "AlertSeverity", alert_delete, &ada).await?;
    let alert_rule = rules(&pool).await?;
    let found = alert_rule
        .iter()
        .find(|(rule, ..)| rule == ALERT_RULE)
        .map(|row| (row.1, row.2.clone()));
    assert_eq!(
        found,
        Some((false, Some(json!({"severitiesDeleted": true}))))
    );
    Ok(())
}

/// A pause the database refuses is logged: the delete has happened, and stands.
#[tokio::test]
async fn a_pause_that_fails_leaves_the_delete_standing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    sqlx::query(
        r#"CREATE FUNCTION ou_test_refuse() RETURNS trigger LANGUAGE plpgsql AS $fn$
           BEGIN RAISE EXCEPTION 'refused'; END $fn$"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER ou_test_refuse BEFORE UPDATE ON "TeamComplianceSetting" FOR EACH ROW EXECUTE FUNCTION ou_test_refuse()"#,
    )
    .execute(&pool)
    .await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);
    let before = rules(&pool).await?;

    for (table_name, id) in [
        ("IncidentSeverity", CRITICAL),
        ("AlertSeverity", ALERT_CRITICAL),
    ] {
        assert_eq!(
            delete(&service, table_name, json!({"_id": id}), &ada).await,
            Ok(1),
            "{table_name}"
        );
    }
    assert_eq!(rules(&pool).await?, before);
    Ok(())
}

/// Updates write as before once the guards let them through.
#[tokio::test]
async fn an_update_the_guards_let_through_is_written() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    seed(&pool).await?;
    let service = lists(&pool)?;
    let ada = member(USER_A);
    let renamed = json!({"name": "Fixed"});
    assert_eq!(
        update(&service, "IncidentState", RESOLVED, renamed, &ada).await,
        Ok(1)
    );
    let update_by = UpdateBy::new(
        row(json!({"_id": POSTMORTEM})),
        row(json!({"order": 6})),
        ada.clone(),
    );
    assert_eq!(
        service.update_by(table("IncidentState")?, update_by).await,
        Ok(1)
    );
    Ok(())
}
