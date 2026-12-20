//! Private incidents, alerts and episodes, read and written through `PgService` as Node's
//! privacy filters and private record rule allow (`record_privacy`): over the in-memory
//! executor, and over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`). Every route reaches the rows
//! through `PgService`, so each is held here: a read, a count and a grouped count, an update
//! and a delete, through a relation and through the parts of a record, and a create under one
//! (a part is never moved to another record by a member: its key is no member's to update).
//! OneUptime AI's fixes, which name an incident or an alert or neither, are read as the incident
//! or alert they name is.

use async_trait::async_trait;
use ou_db_pg::record_privacy::{private_parent_write_reason, PRIVATE_WRITE_REASON};
use ou_db_pg::{
    CreateBy, DatabaseRequestType, DbError, HookContext, InMemoryPgExecutor, InteractionProps,
    ModelHooks, OnCreate, PgExecutor, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "1a000000-0000-4000-8000-000000000001";
const ADMIN: &str = "1b000000-0000-4000-8000-000000000001";
const NAMED: &str = "1b000000-0000-4000-8000-000000000002";
const TEAMMATE: &str = "1b000000-0000-4000-8000-000000000003";
const INVITED: &str = "1b000000-0000-4000-8000-000000000004";
const OUTSIDER: &str = "1b000000-0000-4000-8000-000000000005";
const EDITOR: &str = "1b000000-0000-4000-8000-000000000006";
const LABELLED: &str = "1b000000-0000-4000-8000-000000000007";
const LIMITED: &str = "1b000000-0000-4000-8000-000000000008";
const BLIND: &str = "1b000000-0000-4000-8000-000000000009";
const OWNING: &str = "1c000000-0000-4000-8000-000000000001";
const OTHER: &str = "1c000000-0000-4000-8000-000000000002";
const LABELLED_TEAM: &str = "1c000000-0000-4000-8000-000000000003";
const LABEL: &str = "1d000000-0000-4000-8000-000000000001";
const STATE: &str = "1d000000-0000-4000-8000-000000000002";
const SEVERITY: &str = "1d000000-0000-4000-8000-000000000003";
const EPISODE: &str = "1e000000-0000-4000-8000-000000000001";
const PUBLIC: &str = "1e000000-0000-4000-8000-000000000002";
const PRIVATE: &str = "1e000000-0000-4000-8000-000000000003";
const PRIVATE_TOO: &str = "1e000000-0000-4000-8000-000000000004";
const NOTE_ON_PUBLIC: &str = "1f000000-0000-4000-8000-000000000001";
const NOTE_ON_PRIVATE: &str = "1f000000-0000-4000-8000-000000000002";
const LOG_ON_PUBLIC: &str = "1f000000-0000-4000-8000-000000000003";
const LOG_ON_PRIVATE: &str = "1f000000-0000-4000-8000-000000000004";
const LOG_ON_NOTHING: &str = "1f000000-0000-4000-8000-000000000005";
const FIX_ON_PUBLIC: &str = "2a000000-0000-4000-8000-000000000001";
const FIX_ON_PRIVATE: &str = "2a000000-0000-4000-8000-000000000002";
const FIX_ON_NOTHING: &str = "2a000000-0000-4000-8000-000000000003";

/// What the hook below reads as a note to move under the private incident.
const MOVED_BY_A_HOOK: &str = "Moved by a hook";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A note's hook that puts the note under the private incident when its text says so: what a
/// hook naming another parent than the create did looks like.
#[derive(Debug)]
struct MovingNoteHooks;

#[async_trait]
impl ModelHooks for MovingNoteHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by.data.get("note") == Some(&json!(MOVED_BY_A_HOOK)) {
            create_by
                .data
                .insert("incidentId".to_string(), json!(PRIVATE));
        }
        Ok(OnCreate::new(create_by))
    }
}

fn service(executor: Arc<dyn PgExecutor>) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    hooks.register("IncidentInternalNote", Arc::new(MovingNoteHooks))?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    Ok(PgService::new(executor, config))
}

/// A permission row, given by `team` when it names one.
fn grant(permission: &str, team: Option<&str>) -> UserPermission {
    let mut row = UserPermission::allow(permission);
    row.team_id = team.map(ToString::to_string);
    row
}

/// What every person below reads.
fn reading(team: Option<&str>) -> Vec<UserPermission> {
    [
        "ReadProjectIncident",
        "ReadIncidentInternalNote",
        "ReadEmailLog",
        "ReadIncidentEpisode",
    ]
    .into_iter()
    .map(|permission| grant(permission, team))
    .collect()
}

fn person(user: &str, permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The people of the project, by what they may do with its private incidents.
struct People {
    /// A Project Admin, who sees and changes every private record.
    admin: InteractionProps,
    /// Named on the private incident, who may edit incidents.
    named: InteractionProps,
    /// A member of the team that owns the private incident, which lets them read it; their
    /// other team lets them write notes and incidents.
    teammate: InteractionProps,
    /// Invited to the owning team, without having accepted.
    invited: InteractionProps,
    /// Owns nothing, and may read and write incidents and their notes.
    outsider: InteractionProps,
    /// A member of the owning team, which lets them write notes.
    editor: InteractionProps,
    /// A member of a team owning both private incidents, which lets them edit incidents
    /// carrying its label: one of the two does.
    labelled: InteractionProps,
    /// Named on the second private incident, who may edit incidents carrying the label it
    /// does not carry.
    limited: InteractionProps,
    /// May write notes, and read no incident.
    blind: InteractionProps,
}

fn people() -> People {
    let writing = |team: Option<&str>| {
        [
            "CreateIncidentInternalNote",
            "EditIncidentInternalNote",
            "DeleteIncidentInternalNote",
            "EditProjectIncident",
            "DeleteProjectIncident",
        ]
        .into_iter()
        .map(|permission| grant(permission, team))
        .collect::<Vec<_>>()
    };
    let with = |mut first: Vec<UserPermission>, second: Vec<UserPermission>| {
        first.extend(second);
        first
    };
    let labelled_edit =
        |team: Option<&str>| vec![grant("EditProjectIncident", team).with_labels([LABEL])];
    People {
        admin: person(ADMIN, vec![UserPermission::allow("ProjectAdmin")]),
        named: person(
            NAMED,
            with(reading(None), vec![grant("EditProjectIncident", None)]),
        ),
        teammate: person(TEAMMATE, with(reading(Some(OWNING)), writing(Some(OTHER)))),
        invited: person(INVITED, reading(None)),
        outsider: person(OUTSIDER, with(reading(None), writing(None))),
        editor: person(
            EDITOR,
            with(
                reading(None),
                vec![
                    grant("CreateIncidentInternalNote", Some(OWNING)),
                    grant("EditIncidentInternalNote", Some(OWNING)),
                ],
            ),
        ),
        labelled: person(
            LABELLED,
            with(reading(None), labelled_edit(Some(LABELLED_TEAM))),
        ),
        limited: person(LIMITED, with(reading(None), labelled_edit(None))),
        blind: person(BLIND, vec![grant("CreateIncidentInternalNote", None)]),
    }
}

/// The project, its people and teams, and its incidents - two of them private - with what is
/// kept with them, written as OneUptime.
async fn seed(service: &PgService) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let create = |name: &'static str, data: Value| {
        let root = root.clone();
        async move {
            service
                .create(table(name)?, row(data), &root, Vec::new())
                .await?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }
    };
    create(
        "Project",
        json!({ "_id": PROJECT, "name": "Acme", "slug": "acme" }),
    )
    .await?;
    let users = [
        ADMIN, NAMED, TEAMMATE, INVITED, OUTSIDER, EDITOR, LABELLED, LIMITED, BLIND,
    ];
    for (index, user) in users.into_iter().enumerate() {
        let email = format!("person{index}@example.com");
        let slug = format!("person-{index}");
        create("User", json!({ "_id": user, "email": email, "slug": slug })).await?;
    }
    for (team, name) in [
        (OWNING, "SRE"),
        (OTHER, "Support"),
        (LABELLED_TEAM, "Payments"),
    ] {
        let data = json!({ "_id": team, "projectId": PROJECT, "name": name, "slug": name });
        create("Team", data).await?;
    }
    let memberships = [
        (OWNING, TEAMMATE, true),
        (OTHER, TEAMMATE, true),
        (OWNING, EDITOR, true),
        (OWNING, INVITED, false),
        (LABELLED_TEAM, LABELLED, true),
    ];
    for (team, user, accepted) in memberships {
        let data = json!({
            "projectId": PROJECT, "teamId": team, "userId": user,
            "hasAcceptedInvitation": accepted,
        });
        create("TeamMember", data).await?;
    }
    let label = json!({ "_id": LABEL, "projectId": PROJECT, "name": "Payments", "slug": "payments", "color": "#000000" });
    create("Label", label).await?;
    let state = json!({ "_id": STATE, "projectId": PROJECT, "name": "Created", "slug": "created", "color": "#ff0000", "order": 1 });
    create("IncidentState", state).await?;
    let severity = json!({ "_id": SEVERITY, "projectId": PROJECT, "name": "High", "slug": "high", "color": "#ff0000", "order": 1 });
    create("IncidentSeverity", severity).await?;
    let episode = json!({ "_id": EPISODE, "projectId": PROJECT, "title": "Breach episode", "isPrivate": true, "currentIncidentStateId": STATE });
    create("IncidentEpisode", episode).await?;
    let incident = |id: &str, title: &str, private: bool| {
        json!({
            "_id": id, "projectId": PROJECT, "title": title, "isPrivate": private,
            "currentIncidentStateId": STATE, "incidentSeverityId": SEVERITY,
        })
    };
    let mut public = incident(PUBLIC, "Checkout is slow", false);
    public["incidentEpisodeId"] = json!(EPISODE);
    create("Incident", public).await?;
    let mut private = incident(PRIVATE, "Card data exposed", true);
    private["labels"] = json!([LABEL]);
    create("Incident", private).await?;
    create("Incident", incident(PRIVATE_TOO, "Refunds leaked", true)).await?;
    let owners = [
        ("IncidentOwnerUser", "userId", NAMED, PRIVATE),
        ("IncidentOwnerTeam", "teamId", OWNING, PRIVATE),
        ("IncidentOwnerTeam", "teamId", LABELLED_TEAM, PRIVATE),
        ("IncidentOwnerTeam", "teamId", LABELLED_TEAM, PRIVATE_TOO),
        ("IncidentOwnerUser", "userId", LIMITED, PRIVATE_TOO),
    ];
    for (owners, by, owner, incident) in owners {
        let data = json!({ "projectId": PROJECT, by: owner, "incidentId": incident });
        create(owners, data).await?;
    }
    for (id, incident, note) in [
        (NOTE_ON_PUBLIC, PUBLIC, "Restarted the pods"),
        (NOTE_ON_PRIVATE, PRIVATE, "Rotated the keys"),
    ] {
        let data = json!({ "_id": id, "projectId": PROJECT, "incidentId": incident, "note": note });
        create("IncidentInternalNote", data).await?;
    }
    for (id, incident) in [
        (LOG_ON_PUBLIC, Some(PUBLIC)),
        (LOG_ON_PRIVATE, Some(PRIVATE)),
        (LOG_ON_NOTHING, None),
    ] {
        let data = json!({
            "_id": id, "projectId": PROJECT, "subject": "Incident update",
            "status": "Success", "incidentId": incident,
        });
        create("EmailLog", data).await?;
    }
    Ok(())
}

/// The ids of the rows of `name` `props` reads where `query` holds, in order.
async fn read_ids(
    service: &PgService,
    name: &str,
    query: Value,
    props: &InteractionProps,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    let found = service
        .find_by(
            table(name)?,
            row(query),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    let mut ids: Vec<String> = found
        .rows
        .iter()
        .filter_map(|row| {
            row.get("_id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    ids.sort();
    Ok(ids)
}

async fn count(
    service: &PgService,
    name: &str,
    query: Value,
    props: &InteractionProps,
) -> Result<u64, Box<dyn std::error::Error>> {
    Ok(service
        .count_by(table(name)?, row(query), None, props, false)
        .await?
        .count)
}

/// Why `props`' write `op` of the record `id` of `name` changed nothing, after it changed
/// nothing.
async fn unwritten(
    service: &PgService,
    name: &str,
    id: &str,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<DbError, Box<dyn std::error::Error>> {
    let id = uuid::Uuid::parse_str(id)?;
    let table = table(name)?;
    let written = match op {
        DatabaseRequestType::Delete => service.delete_one_by_id(table, id, false, props).await?,
        _ => {
            let data = row(json!({ "title": "Renamed", "note": "Rewritten" }));
            let data = data
                .into_iter()
                .filter(|(column, _)| ou_db_pg::find_column(table, column).is_some())
                .collect();
            service
                .update_one_by_id(table, id, data, None, props)
                .await?
        }
    };
    assert_eq!(written, 0, "{name} {id} was written");
    Ok(service
        .get_unwritten_by_id_error(table, id, props, op)
        .await)
}

async fn create_note(
    service: &PgService,
    incident: &str,
    note: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let table = table("IncidentInternalNote").map_err(DbError::BadData)?;
    let data = row(json!({ "incidentId": incident, "note": note }));
    service
        .create(table, data, props, Vec::new())
        .await
        .map(|_| ())
}

fn refused_as_missing(subject: &str, model: &str, id: &str) -> DbError {
    DbError::BadData(format!(
        "This {subject} references records that are not in this project: {model} \"{id}\". Please pick values from this project and try again."
    ))
}

async fn reads_and_counts(service: &PgService, people: &People) -> TestResult {
    let every_incident = vec![
        PUBLIC.to_string(),
        PRIVATE.to_string(),
        PRIVATE_TOO.to_string(),
    ];
    // A member who owns no private incident reads, counts and groups the public one alone.
    let outsider = &people.outsider;
    assert_eq!(
        read_ids(service, "Incident", json!({}), outsider).await?,
        [PUBLIC]
    );
    assert_eq!(count(service, "Incident", json!({}), outsider).await?, 1);
    let incident = table("Incident")?;
    let by_state = ["currentIncidentStateId".to_string()];
    let groups = service
        .count_by_group(incident, Map::new(), &by_state, outsider, false)
        .await?;
    assert_eq!(
        groups.groups.iter().map(|group| group.count).sum::<u64>(),
        1
    );
    let private = uuid::Uuid::parse_str(PRIVATE)?;
    assert_eq!(
        service
            .find_one_by_id(incident, private, None, outsider)
            .await?,
        None
    );
    // Nor does one invited to the owning team who has not accepted.
    assert_eq!(
        read_ids(service, "Incident", json!({}), &people.invited).await?,
        [PUBLIC]
    );
    // Its owners read it: named on it, or a member of a team that owns it.
    let mut seen_by_owner = vec![PUBLIC.to_string(), PRIVATE.to_string()];
    seen_by_owner.sort();
    assert_eq!(
        read_ids(service, "Incident", json!({}), &people.named).await?,
        seen_by_owner
    );
    assert_eq!(
        read_ids(service, "Incident", json!({}), &people.teammate).await?,
        seen_by_owner
    );
    // Project Admins read every one.
    let mut all = every_incident.clone();
    all.sort();
    assert_eq!(
        read_ids(service, "Incident", json!({}), &people.admin).await?,
        all
    );
    let groups = service
        .count_by_group(incident, Map::new(), &by_state, &people.admin, false)
        .await?;
    assert_eq!(
        groups.groups.iter().map(|group| group.count).sum::<u64>(),
        3
    );
    // OneUptime's own count runs no hook, and the services' countBy narrows it all the same.
    let mut unhooked = outsider.clone();
    unhooked.ignore_hooks = true;
    assert_eq!(count(service, "Incident", json!({}), &unhooked).await?, 1);

    // The parts of a private incident are read as it is.
    assert_eq!(
        read_ids(service, "IncidentInternalNote", json!({}), outsider).await?,
        [NOTE_ON_PUBLIC]
    );
    assert_eq!(
        count(service, "IncidentInternalNote", json!({}), outsider).await?,
        1
    );
    assert_eq!(
        count(service, "IncidentInternalNote", json!({}), &people.named).await?,
        2
    );
    // What OneUptime sent about one is read by those who see it; a log about nothing by all.
    let mut logs = vec![LOG_ON_PUBLIC.to_string(), LOG_ON_NOTHING.to_string()];
    logs.sort();
    assert_eq!(
        read_ids(service, "EmailLog", json!({}), outsider).await?,
        logs
    );
    assert_eq!(
        count(service, "EmailLog", json!({}), &people.named).await?,
        3
    );

    // A private episode reached through the public incident's relation: selected only by those
    // who see it, its id as the incident's own column; filtered by only where they see it.
    let mut select = Map::new();
    select.insert("title".to_string(), json!(true));
    select.insert("incidentEpisodeId".to_string(), json!(true));
    select.insert("incidentEpisode".to_string(), json!({ "title": true }));
    let public = uuid::Uuid::parse_str(PUBLIC)?;
    let read = service
        .find_one_by_id(incident, public, Some(&select), outsider)
        .await?
        .ok_or("the public incident")?;
    assert_eq!(read.get("incidentEpisode"), Some(&Value::Null));
    assert_eq!(read.get("incidentEpisodeId"), Some(&json!(EPISODE)));
    // One they see is selected through a relation as it is: a note's public incident.
    let mut through_note = Map::new();
    through_note.insert("incident".to_string(), json!({ "title": true }));
    let note_on_public = uuid::Uuid::parse_str(NOTE_ON_PUBLIC)?;
    let read = service
        .find_one_by_id(
            table("IncidentInternalNote")?,
            note_on_public,
            Some(&through_note),
            outsider,
        )
        .await?
        .ok_or("the note on the public incident")?;
    assert_eq!(read["incident"]["title"], json!("Checkout is slow"));
    // A read that runs no hook keeps no note to what its reader sees, so the relation checks
    // the incident itself: one they see is selected as it is, one they don't is left out.
    let read = service
        .find_one_by_id(
            table("IncidentInternalNote")?,
            note_on_public,
            Some(&through_note),
            &unhooked,
        )
        .await?
        .ok_or("the note on the public incident, read with no hook")?;
    assert_eq!(read["incident"]["title"], json!("Checkout is slow"));
    let note_on_private = uuid::Uuid::parse_str(NOTE_ON_PRIVATE)?;
    let read = service
        .find_one_by_id(
            table("IncidentInternalNote")?,
            note_on_private,
            Some(&through_note),
            &unhooked,
        )
        .await?
        .ok_or("the note on the private incident, read with no hook")?;
    assert_eq!(read.get("incident"), Some(&Value::Null));
    let read = service
        .find_one_by_id(incident, public, Some(&select), &people.admin)
        .await?
        .ok_or("the public incident")?;
    assert_eq!(read["incidentEpisode"]["title"], json!("Breach episode"));
    let mut by_id = Map::new();
    by_id.insert("incidentEpisode".to_string(), json!({ "_id": true }));
    let read = service
        .find_one_by_id(incident, public, Some(&by_id), outsider)
        .await?
        .ok_or("the public incident")?;
    assert_eq!(read["incidentEpisode"]["_id"], json!(EPISODE));
    let through_episode = json!({ "incidentEpisode": { "title": "Breach episode" } });
    assert_eq!(
        count(service, "Incident", through_episode.clone(), outsider).await?,
        0
    );
    assert_eq!(
        count(service, "Incident", through_episode, &people.admin).await?,
        1
    );
    Ok(())
}

/// OneUptime AI's fixes, read and counted as Node's `AutoRemediationSuggestionService` reads
/// them (`applyOptional*RelatedRecordPrivacyFilter`): one about a private incident only by those
/// who see the incident, one about no incident or alert by everyone who reads fixes. The fixes
/// go again at the end, so the writes below find what they found before.
async fn fixes(service: &PgService, people: &People) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let fixes = table("AutoRemediationSuggestion")?;
    for (id, incident) in [
        (FIX_ON_PUBLIC, Some(PUBLIC)),
        (FIX_ON_PRIVATE, Some(PRIVATE)),
        (FIX_ON_NOTHING, None),
    ] {
        let data = json!({
            "_id": id, "projectId": PROJECT, "incidentId": incident, "status": "Suggested",
            "executionMode": "Suggest", "suggestionType": "Runbook",
            "autoResolveOnRecovery": false,
        });
        service.create(fixes, row(data), &root, Vec::new()).await?;
    }
    let member = |user: &str| person(user, vec![grant("ProjectMember", None)]);
    let sorted = |ids: &[&str]| {
        let mut ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
        ids.sort();
        ids
    };
    let others = sorted(&[FIX_ON_PUBLIC, FIX_ON_NOTHING]);
    let every = sorted(&[FIX_ON_PUBLIC, FIX_ON_PRIVATE, FIX_ON_NOTHING]);
    // A member who owns no private incident reads and counts the others, and finds the private
    // incident's fix by its id no more than the incident; nor does one only invited to the team
    // that owns it.
    for reader in [member(OUTSIDER), member(INVITED)] {
        let name = "AutoRemediationSuggestion";
        assert_eq!(read_ids(service, name, json!({}), &reader).await?, others);
        assert_eq!(count(service, name, json!({}), &reader).await?, 2);
        let on_private = json!({ "incidentId": PRIVATE });
        assert_eq!(count(service, name, on_private, &reader).await?, 0);
        let id = uuid::Uuid::parse_str(FIX_ON_PRIVATE)?;
        assert_eq!(
            service.find_one_by_id(fixes, id, None, &reader).await?,
            None
        );
        let by_status = ["status".to_string()];
        let groups = service
            .count_by_group(fixes, Map::new(), &by_status, &reader, false)
            .await?;
        assert_eq!(
            groups.groups.iter().map(|group| group.count).sum::<u64>(),
            2
        );
    }
    // Its owners read it - named on it, or a member of a team that owns it - as a Project Admin
    // does.
    for reader in [member(NAMED), member(TEAMMATE), people.admin.clone()] {
        let name = "AutoRemediationSuggestion";
        assert_eq!(read_ids(service, name, json!({}), &reader).await?, every);
        assert_eq!(count(service, name, json!({}), &reader).await?, 3);
    }
    for id in [FIX_ON_PUBLIC, FIX_ON_PRIVATE, FIX_ON_NOTHING] {
        let id = uuid::Uuid::parse_str(id)?;
        service.delete_one_by_id(fixes, id, true, &root).await?;
    }
    Ok(())
}

async fn updates_and_deletes(service: &PgService, people: &People) -> TestResult {
    let update = DatabaseRequestType::Update;
    let delete = DatabaseRequestType::Delete;
    // One who may not read it is told it does not exist.
    let said = unwritten(service, "Incident", PRIVATE, &people.outsider, update).await?;
    assert_eq!(said, DbError::NotFound("Incident not found.".to_string()));
    let said = unwritten(service, "Incident", PRIVATE, &people.outsider, delete).await?;
    assert_eq!(said, DbError::NotFound("Incident not found.".to_string()));
    let said = unwritten(
        service,
        "IncidentInternalNote",
        NOTE_ON_PRIVATE,
        &people.outsider,
        update,
    )
    .await?;
    assert_eq!(
        said,
        DbError::NotFound("Incident Internal Note not found.".to_string())
    );
    // As is one who may read none of them: the read they are refused finds nothing.
    let notes = table("IncidentInternalNote")?;
    let note = uuid::Uuid::parse_str(NOTE_ON_PUBLIC)?;
    let said = service
        .get_unwritten_by_id_error(notes, note, &people.blind, update)
        .await;
    assert_eq!(
        said,
        DbError::NotFound("Incident Internal Note not found.".to_string())
    );
    // One who acts on every private record, refused for any other reason, is told no more.
    let incidents = table("Incident")?;
    let private = uuid::Uuid::parse_str(PRIVATE)?;
    let said = service
        .get_unwritten_by_id_error(incidents, private, &people.admin, delete)
        .await;
    assert_eq!(
        said,
        DbError::NotAuthorized("You do not have permission to delete this incident.".to_string())
    );
    // One who reads it through a team that owns it, but writes through another team, is
    // refused, and told why.
    let said = unwritten(service, "Incident", PRIVATE, &people.teammate, update).await?;
    assert_eq!(
        said,
        DbError::NotAuthorized(format!(
            "You do not have permission to update this incident. {PRIVATE_WRITE_REASON}"
        ))
    );
    let part_refused = |verb: &str| {
        DbError::NotAuthorized(format!(
            "You do not have permission to {verb} this incident internal note. {}",
            private_parent_write_reason("incident")
        ))
    };
    let said = unwritten(
        service,
        "IncidentInternalNote",
        NOTE_ON_PRIVATE,
        &people.teammate,
        update,
    )
    .await?;
    assert_eq!(said, part_refused("update"));
    let said = unwritten(
        service,
        "IncidentInternalNote",
        NOTE_ON_PRIVATE,
        &people.teammate,
        delete,
    )
    .await?;
    assert_eq!(said, part_refused("delete"));
    // A team whose grant is limited to a label reaches the records it owns carrying it.
    let said = unwritten(service, "Incident", PRIVATE_TOO, &people.labelled, update).await?;
    assert_eq!(
        said,
        DbError::NotAuthorized(format!(
            "You do not have permission to update this incident. {PRIVATE_WRITE_REASON}"
        ))
    );
    let renamed = json!({ "title": "Card data exposure" });
    assert_eq!(
        update_rows(
            service,
            "Incident",
            PRIVATE,
            renamed.clone(),
            &people.labelled
        )
        .await?,
        1
    );
    // One the rule lets through who is refused for another reason is told no more than before.
    let said = unwritten(service, "Incident", PRIVATE_TOO, &people.limited, update).await?;
    assert_eq!(
        said,
        DbError::NotAuthorized("You do not have permission to update this incident.".to_string())
    );
    // Its owners write it: named on it, or through a team that owns it; and Project Admins.
    assert_eq!(
        update_rows(service, "Incident", PRIVATE, renamed.clone(), &people.named).await?,
        1
    );
    let rewritten = json!({ "note": "Rotated every key" });
    assert_eq!(
        update_rows(
            service,
            "IncidentInternalNote",
            NOTE_ON_PRIVATE,
            rewritten,
            &people.editor
        )
        .await?,
        1
    );
    assert_eq!(
        update_rows(service, "Incident", PRIVATE_TOO, renamed, &people.admin).await?,
        1
    );
    // The public incident's note is anybody's who may write notes.
    let rewritten = json!({ "note": "Restarted every pod" });
    assert_eq!(
        update_rows(
            service,
            "IncidentInternalNote",
            NOTE_ON_PUBLIC,
            rewritten,
            &people.outsider
        )
        .await?,
        1
    );
    Ok(())
}

/// How many rows `props`' update of the record `id` of `name` to `data` wrote.
async fn update_rows(
    service: &PgService,
    name: &str,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<u64, Box<dyn std::error::Error>> {
    let id = uuid::Uuid::parse_str(id)?;
    Ok(service
        .update_one_by_id(table(name)?, id, row(data), None, props)
        .await?)
}

async fn creates_and_deletes(service: &PgService, people: &People) -> TestResult {
    // A note goes on a private incident only through its owners: one who does not see it is
    // answered as if it did not exist, and one who does in so many words.
    let said = create_note(service, PRIVATE, "Looked into it", &people.outsider).await;
    assert_eq!(
        said,
        Err(refused_as_missing(
            "incident internal note",
            "Incident",
            PRIVATE
        ))
    );
    let said = create_note(service, PRIVATE, "Looked into it", &people.blind).await;
    assert_eq!(
        said,
        Err(refused_as_missing(
            "incident internal note",
            "Incident",
            PRIVATE
        ))
    );
    let refused = DbError::NotAuthorized(format!(
        "You do not have permission to create Incident Internal Note. {}",
        private_parent_write_reason("incident")
    ));
    let said = create_note(service, PRIVATE, "Looked into it", &people.teammate).await;
    assert_eq!(said, Err(refused.clone()));
    // A hook that puts the note under it is held as the create is.
    let said = create_note(service, PUBLIC, MOVED_BY_A_HOOK, &people.teammate).await;
    assert_eq!(said, Err(refused));
    create_note(service, PRIVATE, "Looked into it", &people.editor).await?;
    create_note(service, PRIVATE, "Looked into it", &people.admin).await?;
    create_note(service, PUBLIC, "Looked into it", &people.outsider).await?;

    // A Project Admin deletes any one; a member who does not own it, none.
    let private = uuid::Uuid::parse_str(PRIVATE_TOO)?;
    let incident = table("Incident")?;
    assert_eq!(
        service
            .delete_one_by_id(incident, private, false, &people.outsider)
            .await?,
        0
    );
    assert_eq!(
        service
            .delete_one_by_id(incident, private, false, &people.admin)
            .await?,
        1
    );
    Ok(())
}

/// What a write would do, asked of its checks without making it (`find_one_updatable_by_id`,
/// `find_one_deletable_by_id`, `check_caller_may_create`, as a record's page asks), is what the
/// write then does, for every person: each change, delete and create asked first, then made.
async fn asked_without_writing(service: &PgService, people: &People) -> TestResult {
    let everyone = [
        ("admin", &people.admin),
        ("named", &people.named),
        ("teammate", &people.teammate),
        ("invited", &people.invited),
        ("outsider", &people.outsider),
        ("editor", &people.editor),
        ("labelled", &people.labelled),
        ("limited", &people.limited),
        ("blind", &people.blind),
    ];
    let incidents = table("Incident")?;
    let notes = table("IncidentInternalNote")?;
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let mut made = (0, 0, 0);
    for (who, props) in everyone {
        for incident in [PUBLIC, PRIVATE] {
            let id = uuid::Uuid::parse_str(incident)?;
            let asked = service
                .find_one_updatable_by_id(incidents, id, &select, props)
                .await;
            let renamed = row(json!({ "title": format!("Renamed by {who}") }));
            let written = service
                .update_one_by_id(incidents, id, renamed, None, props)
                .await;
            let is_written = matches!(written, Ok(n) if n > 0);
            assert_eq!(
                matches!(asked, Ok(Some(_))),
                is_written,
                "{who} changing incident {incident}: asked {asked:?}, wrote {written:?}"
            );
            made.0 += usize::from(is_written);

            let note = row(json!({ "projectId": PROJECT, "incidentId": incident, "note": who }));
            let asked = service
                .check_caller_may_create(notes, note.clone(), props)
                .await;
            let created = service.create(notes, note, props, Vec::new()).await;
            assert_eq!(
                asked.is_ok(),
                created.is_ok(),
                "{who} adding a note to incident {incident}: asked {asked:?}, made {:?}",
                created.map(|_| ())
            );
            made.1 += usize::from(asked.is_ok());

            let theirs =
                row(json!({ "projectId": PROJECT, "incidentId": incident, "note": "Old" }));
            let note = service
                .create(notes, theirs, &root, Vec::new())
                .await?
                .record;
            let id = uuid::Uuid::parse_str(note["_id"].as_str().ok_or("the note's _id")?)?;
            let asked = service
                .find_one_deletable_by_id(notes, id, &select, props)
                .await;
            let deleted = service.delete_one_by_id(notes, id, false, props).await;
            let is_deleted = matches!(deleted, Ok(n) if n > 0);
            assert_eq!(
                matches!(asked, Ok(Some(_))),
                is_deleted,
                "{who} deleting a note on incident {incident}: asked {asked:?}, deleted {deleted:?}"
            );
            made.2 += usize::from(is_deleted);
        }
    }
    // Some of each were made, and some refused: the answers were weighed both ways.
    for count in [made.0, made.1, made.2] {
        assert!(count > 0 && count < 2 * everyone.len(), "{made:?}");
    }
    Ok(())
}

async fn scenario(service: &PgService) -> TestResult {
    seed(service).await?;
    let people = people();
    reads_and_counts(service, &people).await?;
    fixes(service, &people).await?;
    updates_and_deletes(service, &people).await?;
    creates_and_deletes(service, &people).await?;
    asked_without_writing(service, &people).await
}

#[tokio::test]
async fn private_records_are_read_and_written_as_nodes_privacy_filters_allow_in_memory(
) -> TestResult {
    let service = service(Arc::new(InMemoryPgExecutor::new()))?;
    scenario(&service).await
}

#[tokio::test]
async fn private_records_are_read_and_written_as_nodes_privacy_filters_allow_on_postgres(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(Arc::new(SqlxPgExecutor::new(pool, None)))?;
    scenario(&service).await
}
