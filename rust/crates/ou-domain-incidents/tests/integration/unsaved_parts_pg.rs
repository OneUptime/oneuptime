//! A note or a root cause that comes with a change of state and cannot be saved (#17700). The
//! state is changed, the other parts are saved and all that follows a change is done; then the
//! answer says what is missing and why, and it can be sent again on its own.

use crate::on_call_world::{
    member, run_sql, signed_in, without_links, Kind, OnCallWorld, Severity, State, TestResult, ADA,
    PROJECT,
};
use chrono::{Duration, Utc};
use ou_db_pg::{
    find_table, CreateBy, DbError, InteractionProps, PermissionScope, PlanType,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// The states of a maintenance event, in their order.
const SCHEDULED: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6601);
const ONGOING: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6602);

/// What can come with a change of state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    RootCause,
    PublicNote,
    PrivateNote,
}

impl Part {
    const ALL: [Self; 3] = [Self::RootCause, Self::PublicNote, Self::PrivateNote];

    /// What a request calls it, and what its answer does.
    const fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::RootCause => ("writtenRootCause", "root cause"),
            Self::PublicNote => ("publicNote", "public note"),
            Self::PrivateNote => ("privateNote", "private note"),
        }
    }

    fn text(self) -> String {
        format!("This is the {}.", self.names().1)
    }
}

/// What has a state, and a timeline of its states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Record {
    Of(Kind),
    Event,
}

const RECORDS: [Record; 5] = [
    Record::Of(Kind::Incident),
    Record::Of(Kind::Alert),
    Record::Of(Kind::IncidentEpisode),
    Record::Of(Kind::AlertEpisode),
    Record::Event,
];

impl Record {
    /// Its table, and the column of the state it is in.
    const fn table(self) -> (&'static str, &'static str) {
        match self {
            Self::Of(kind) => (kind.table(), kind.state_column()),
            Self::Event => ("ScheduledMaintenance", "currentScheduledMaintenanceStateId"),
        }
    }

    /// Its timeline, with the columns of the record and of the state.
    const fn timeline(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Of(kind) => kind.state_timeline(),
            Self::Event => (
                "ScheduledMaintenanceStateTimeline",
                "scheduledMaintenanceId",
                "scheduledMaintenanceStateId",
            ),
        }
    }

    /// The state the tests move it to.
    const fn next(self) -> Uuid {
        match self {
            Self::Of(kind) => kind.state(State::Acknowledged),
            Self::Event => ONGOING,
        }
    }

    /// Where `part` is kept, when a record of its kind has such a part: the table, the column
    /// that names the record and the one of the text.
    fn keeps(self, part: Part) -> Option<(String, &'static str, &'static str)> {
        let table = self.table().0;
        let of_alerts = matches!(self, Self::Of(kind) if kind.is_of_alerts());
        let record = self.timeline().1;
        match part {
            Part::RootCause if self != Self::Event => Some((table.to_string(), "_id", "rootCause")),
            Part::PublicNote if !of_alerts => Some((format!("{table}PublicNote"), record, "note")),
            Part::PrivateNote => Some((format!("{table}InternalNote"), record, "note")),
            Part::RootCause | Part::PublicNote => None,
        }
    }

    fn parts(self) -> Vec<Part> {
        let has = |part: &Part| self.keeps(*part).is_some();
        Part::ALL.into_iter().filter(has).collect()
    }
}

fn object(row: Value) -> Map<String, Value> {
    row.as_object().cloned().unwrap_or_default()
}

struct World(OnCallWorld);

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let states = format!(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color",
                   "order", "isScheduledState", "isOngoingState")
               VALUES ('{SCHEDULED}', 1, '{PROJECT}', 'Scheduled', 'scheduled', '#dc2626', 1, TRUE, FALSE),
                      ('{ONGOING}', 1, '{PROJECT}', 'Ongoing', 'ongoing', '#dc2626', 2, FALSE, TRUE);"#
        );
        run_sql(&world.pool, states).await?;
        Ok(Some(Self(world)))
    }

    async fn open(&self, of: Record) -> TestResult<Uuid> {
        match of {
            Record::Of(kind) => self.0.open(kind, Severity::Critical, &[]).await,
            Record::Event => {
                let now = Utc::now();
                let event = json!({
                    "projectId": PROJECT,
                    "title": "New disks",
                    "startsAt": now + Duration::hours(1),
                    "endsAt": now + Duration::hours(2),
                });
                self.0.create_row("ScheduledMaintenance", event).await
            }
        }
    }

    /// From here on the database takes no `parts` of a record like `of`.
    async fn refuse(&self, of: Record, parts: &[Part]) -> TestResult {
        let mut sql = "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$
                       BEGIN RAISE EXCEPTION 'the disk is full'; END $$;"
            .to_string();
        for part in parts {
            let (table, _, text) = of.keeps(*part).ok_or("no such part")?;
            let write = match part {
                Part::RootCause => format!(r#"UPDATE OF "{text}""#),
                Part::PublicNote | Part::PrivateNote => "INSERT".to_string(),
            };
            sql.push_str(&format!(
                r#"CREATE TRIGGER refuse BEFORE {write} ON "{table}"
                   FOR EACH ROW EXECUTE FUNCTION refuse();"#
            ));
        }
        run_sql(&self.0.pool, sql).await
    }

    /// The database takes everything again.
    async fn recover(&self) -> TestResult {
        run_sql(&self.0.pool, "DROP FUNCTION refuse() CASCADE".to_string()).await
    }

    /// Ada moves the record on, with `parts`: the error she is answered with, if any.
    async fn change(
        &self,
        of: Record,
        record: Uuid,
        parts: &[Part],
    ) -> TestResult<Option<DbError>> {
        self.change_as(signed_in(ADA), of, record, parts).await
    }

    /// The same for a request by `by`.
    async fn change_as(
        &self,
        by: InteractionProps,
        of: Record,
        record: Uuid,
        parts: &[Part],
    ) -> TestResult<Option<DbError>> {
        let (timeline, record_column, state_column) = of.timeline();
        let row = json!({ "projectId": PROJECT, record_column: record, state_column: of.next() });
        let mut change = CreateBy::new(object(row), by);
        for part in parts {
            let name = part.names().0.to_string();
            change.misc_data_props.insert(name, json!(part.text()));
        }
        let timeline = find_table(timeline).ok_or("no such table")?;
        Ok(self.0.service.create_with(timeline, change).await.err())
    }

    /// Ada sends `part` on its own.
    async fn send(&self, of: Record, record: Uuid, part: Part) -> TestResult {
        let (table, record_column, text) = of.keeps(part).ok_or("no such part")?;
        let ada = signed_in(ADA);
        if part == Part::RootCause {
            let table = find_table(&table).ok_or("no such table")?;
            let written = object(json!({ text: part.text() }));
            let service = &self.0.service;
            service
                .update_one_by_id(table, record, written, None, &ada)
                .await?;
        } else {
            let note = json!({ "projectId": PROJECT, record_column: record, text: part.text() });
            self.0.create_row_as(&table, note, &ada).await?;
        }
        Ok(())
    }

    /// What the record has of `part`.
    async fn kept(&self, of: Record, record: Uuid, part: Part) -> TestResult<Vec<String>> {
        let (table, record_column, text) = of.keeps(part).ok_or("no such part")?;
        let texts = format!(
            r#"SELECT "{text}" FROM "{table}" WHERE "{record_column}" = $1 AND "{text}" IS NOT NULL"#
        );
        let texts = sqlx::query_scalar(AssertSqlSafe(texts)).bind(record);
        Ok(texts.fetch_all(&self.0.pool).await?)
    }

    async fn is_changed(&self, of: Record, record: Uuid) -> TestResult<bool> {
        let (table, state) = of.table();
        let is_next = format!(r#"SELECT "{state}" = $2 FROM "{table}" WHERE "_id" = $1"#);
        let is_next = sqlx::query_scalar(AssertSqlSafe(is_next)).bind(record);
        Ok(is_next.bind(of.next()).fetch_one(&self.0.pool).await?)
    }
}

/// Each part of a change is lost once, for every kind of record. The rest is saved, and nothing
/// but the answer would tell of it.
#[tokio::test]
async fn a_change_says_which_part_of_it_was_not_saved_and_why() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in RECORDS {
        let parts = of.parts();
        for lost in parts.clone() {
            let what = format!("{of:?}: {lost:?}");
            let record = w.open(of).await?;
            w.refuse(of, &[lost]).await?;
            let answer = w.change(of, record, &parts).await?;
            w.recover().await?;

            let said = format!(
                "The state was changed, but the {} sent with it was not saved. OneUptime could not write it. Please send it again on its own.",
                lost.names().1
            );
            assert_eq!(answer, Some(DbError::Failed(said)), "{what}");
            assert!(w.is_changed(of, record).await?, "{what}");
            for part in &parts {
                let expected: Vec<String> =
                    (*part != lost).then(|| part.text()).into_iter().collect();
                let kept = w.kept(of, record, *part).await?;
                assert_eq!(kept, expected, "{what}: {part:?}");
            }
            w.send(of, record, lost).await?;
            assert_eq!(w.kept(of, record, lost).await?, [lost.text()], "{what}");
        }

        let record = w.open(of).await?;
        assert_eq!(w.change(of, record, &parts).await?, None, "{of:?}");
        for part in parts {
            assert_eq!(w.kept(of, record, part).await?, [part.text()], "{of:?}");
        }
    }
    Ok(())
}

/// A change of state is refused whole when its author may not write a part of it.
#[tokio::test]
async fn a_change_with_a_part_its_author_may_not_write_changes_nothing() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in RECORDS {
        let (timeline, record_column, _) = of.timeline();
        let read_parent = match of {
            Record::Of(Kind::Incident) => "ReadProjectIncident",
            Record::Of(Kind::Alert) => "ReadAlert",
            Record::Of(Kind::IncidentEpisode) => "ReadIncidentEpisode",
            Record::Of(Kind::AlertEpisode) => "ReadAlertEpisode",
            Record::Event => "ReadProjectScheduledMaintenance",
        };
        let may_move = member(ADA, &[read_parent, &format!("Create{timeline}")]);
        for part in of.parts() {
            let what = format!("{of:?}: {part:?}");
            let record = w.open(of).await?;
            let answer = w.change_as(may_move.clone(), of, record, &[part]).await?;
            let may_not = match part {
                Part::RootCause => "update the root cause",
                Part::PublicNote => "add a public note",
                Part::PrivateNote => "add an internal note",
            };
            let said = format!("You do not have permission to {may_not} with this state change.");
            assert_eq!(answer, Some(DbError::NotAuthorized(said)), "{what}");
            assert!(!w.is_changed(of, record).await?, "{what}");
            assert!(w.kept(of, record, part).await?.is_empty(), "{what}");
            let lines =
                format!(r#"SELECT COUNT(*) FROM "{timeline}" WHERE "{record_column}" = $1"#);
            let lines: i64 = sqlx::query_scalar(AssertSqlSafe(lines))
                .bind(record)
                .fetch_one(&w.0.pool)
                .await?;
            assert_eq!(lines, 1, "{what}");
        }
    }
    Ok(())
}

/// What a change of an incident's state did besides: whether the SLA counts the response, the
/// states of the linked alerts, and what the record's feed and the runs that paged about it say.
#[derive(Debug, PartialEq, Eq)]
struct Followed {
    is_sla_answered: bool,
    linked: Vec<Uuid>,
    feed: Vec<String>,
    runs: Vec<String>,
}

/// Two incidents that Ada acknowledges with a note, a public note and a root cause: nothing of
/// that is saved for one of them, and she acknowledges the other without any. All else is the
/// same for both.
#[tokio::test]
async fn all_that_follows_a_change_is_done_though_its_parts_were_lost() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let of = Record::Of(Kind::Incident);
    let sla = format!(
        r#"INSERT INTO "IncidentSlaRule" ("version", "projectId", "name", "order", "isEnabled",
               "responseTimeInMinutes", "resolutionTimeInMinutes")
           VALUES (1, '{PROJECT}', 'All', 1, TRUE, 30, 120);
           UPDATE "Project" SET "acknowledgeLinkedAlertsWhenIncidentAcknowledged" = TRUE;"#
    );
    run_sql(&w.0.pool, sla).await?;
    let policy = w.0.policy("Payments", &[(&[ADA], 30)]).await?;

    let mut followed = Vec::new();
    for parts in [of.parts(), Vec::new()] {
        let alert = w.0.open(Kind::Alert, Severity::Critical, &[]).await?;
        let incident =
            w.0.open(Kind::Incident, Severity::Critical, &[policy])
                .await?;
        let link = json!({ "projectId": PROJECT, "incidentId": incident, "alertId": alert });
        w.0.create_row("IncidentAlert", link).await?;
        w.0.wait_for_people(Kind::Incident, incident, 1).await?;
        w.0.settle().await;

        w.refuse(of, &of.parts()).await?;
        let answer = w.change(of, incident, &parts).await?;
        w.recover().await?;
        let why = "OneUptime could not write it.";
        let said = format!("The state was changed, but not everything sent with it was saved. The root cause: {why} The public note: {why} The private note: {why} Please send them again on their own.");
        let expected = (!parts.is_empty()).then_some(DbError::Failed(said));
        assert_eq!(answer, expected);
        w.0.settle().await;
        followed.push(what_followed(&w.0, incident, alert).await?);
    }

    let acknowledged = Kind::Alert.state(State::Acknowledged);
    assert!(followed[0].is_sla_answered);
    assert_eq!(followed[0].linked, [acknowledged]);
    assert_eq!(followed[0].runs, ["Execution Completed"]);
    let is_told = |entry: &String| entry.contains("Acknowledged");
    assert!(followed[0].feed.iter().any(is_told), "{:?}", followed[0]);
    assert_eq!(followed[0], followed[1]);
    Ok(())
}

async fn what_followed(w: &OnCallWorld, incident: Uuid, alert: Uuid) -> TestResult<Followed> {
    let answered = r#"SELECT "respondedAt" IS NOT NULL FROM "IncidentSla" WHERE "incidentId" = $1"#;
    let answered = sqlx::query_scalar(answered).bind(incident);
    let feed = r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1
                  ORDER BY "postedAt", "createdAt", "_id""#;
    let feed: Vec<String> = sqlx::query_scalar(feed)
        .bind(incident)
        .fetch_all(&w.pool)
        .await?;
    // The two incidents and their alerts differ by their numbers.
    let without_number = |entry: &String| {
        let told = without_links(entry);
        told.replace(|character: char| character.is_ascii_digit(), "")
    };
    let mut feed: Vec<String> = feed.iter().map(without_number).collect();
    feed.sort();
    let runs = w.runs(Kind::Incident, incident).await?;
    Ok(Followed {
        is_sla_answered: answered.fetch_one(&w.pool).await?,
        linked: w.state_of(Kind::Alert, alert).await?.into_iter().collect(),
        feed,
        runs: runs.into_iter().map(|run| run.status).collect(),
    })
}

/// #21653 (2): a state change carrying a note or root cause whose permission is blocked for the
/// record's label, granted only for other labels, or limited to owned records not owned by the
/// caller must be refused whole BEFORE changing the record's state or adding a timeline row.
#[tokio::test]
async fn blocked_or_scoped_side_effects_refuse_state_change_whole() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let label_a = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Payments', 'payments', '#ff0000', NOW(), NOW())"#,
    )
    .bind(label_a)
    .bind(PROJECT)
    .execute(&w.0.pool)
    .await?;

    let props_with = |perms: Vec<UserPermission>| -> InteractionProps {
        let mut p = InteractionProps::for_user(ADA.to_string(), Some(PROJECT.to_string()));
        p.current_plan = Some(PlanType::Enterprise);
        p.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        });
        p.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
        );
        p
    };

    let of = Record::Of(Kind::Incident);
    let label_str = label_a.to_string();

    // 1. Label-blocked EditProjectIncident / CreateIncidentInternalNote / CreateIncidentPublicNote
    //    on an incident carrying label A -> refused whole.
    let labelled = w.open(of).await?;
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(labelled)
        .bind(label_a)
        .execute(&w.0.pool)
        .await?;

    for (part, blocked_perm, refusal_phrase) in [
        (
            Part::RootCause,
            "EditProjectIncident",
            "update the root cause",
        ),
        (
            Part::PrivateNote,
            "CreateIncidentInternalNote",
            "add an internal note",
        ),
        (
            Part::PublicNote,
            "CreateIncidentPublicNote",
            "add a public note",
        ),
    ] {
        let caller = props_with(vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("CreateIncidentStateTimeline"),
            UserPermission::allow(blocked_perm),
            UserPermission::block(blocked_perm).with_labels([label_str.as_str()]),
        ]);
        let answer = w.change_as(caller, of, labelled, &[part]).await?;
        assert_eq!(
            answer,
            Some(DbError::NotAuthorized(format!(
                "You do not have permission to {refusal_phrase} with this state change."
            ))),
            "label-blocked {blocked_perm}"
        );
        assert!(
            !w.is_changed(of, labelled).await?,
            "label-blocked {blocked_perm} must not change incident state"
        );
        assert!(w.kept(of, labelled, part).await?.is_empty());
    }

    // 2. Label-scoped EditProjectIncident / CreateIncidentInternalNote granted only for label A
    //    on an incident WITHOUT label A -> refused whole.
    let unlabelled = w.open(of).await?;
    for (part, scoped_perm, refusal_phrase) in [
        (
            Part::RootCause,
            "EditProjectIncident",
            "update the root cause",
        ),
        (
            Part::PrivateNote,
            "CreateIncidentInternalNote",
            "add an internal note",
        ),
    ] {
        let caller = props_with(vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("CreateIncidentStateTimeline"),
            UserPermission::allow(scoped_perm)
                .with_labels([label_str.as_str()])
                .with_scope(PermissionScope::Labels),
        ]);
        let answer = w.change_as(caller, of, unlabelled, &[part]).await?;
        assert_eq!(
            answer,
            Some(DbError::NotAuthorized(format!(
                "You do not have permission to {refusal_phrase} with this state change."
            ))),
            "label-scoped {scoped_perm}"
        );
        assert!(
            !w.is_changed(of, unlabelled).await?,
            "label-scoped {scoped_perm} must not change incident state"
        );
        assert!(w.kept(of, unlabelled, part).await?.is_empty());
    }

    // 3. Owned-scoped EditProjectIncident on an incident NOT owned by caller -> refused whole.
    let owned_only = props_with(vec![
        UserPermission::allow("ReadProjectIncident"),
        UserPermission::allow("CreateIncidentStateTimeline"),
        UserPermission::allow("EditProjectIncident").with_scope(PermissionScope::Owned),
    ]);
    let answer = w
        .change_as(owned_only, of, unlabelled, &[Part::RootCause])
        .await?;
    assert_eq!(
        answer,
        Some(DbError::NotAuthorized(
            "You do not have permission to update the root cause with this state change."
                .to_string()
        ))
    );
    assert!(!w.is_changed(of, unlabelled).await?);
    assert!(w.kept(of, unlabelled, Part::RootCause).await?.is_empty());

    let lines: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" IN ($1, $2)"#,
    )
    .bind(labelled)
    .bind(unlabelled)
    .fetch_one(&w.0.pool)
    .await?;
    assert_eq!(lines, 2, "no refused state change may add a timeline row");
    Ok(())
}
