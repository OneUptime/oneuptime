//! Whose each row of Home's "Needs attention" is (#16255): the people and teams that own it, and
//! whether the reader answers for it, by the rule the notification bell counts by
//! (`ou_db_pg::whose_record`).

use super::*;
use ou_db_pg::whose_record::{Responder, Whose, WhoseRecord};
use ou_db_pg::{extract_uuid, OwnerTableEntry, OwnerTableRegistry, ScopePredicate};
use ou_domain_incidents::responders::Responders;
use ou_schema_ir::PgTableDescriptor;
use std::collections::{HashMap, HashSet};
use tokio::sync::OnceCell;
use uuid::Uuid;

/// Whoever reads Home. What they answer for in the project is asked once, for the first part with
/// a row to weigh.
pub(super) struct Reader<'a> {
    pub(super) project_id: &'a str,
    pub(super) props: &'a InteractionProps,
    responders: Option<&'a dyn Responders>,
    answers_for: OnceCell<Option<Responder>>,
}

impl<'a> Reader<'a> {
    pub(super) fn new(
        project_id: &'a str,
        props: &'a InteractionProps,
        responders: Option<&'a dyn Responders>,
    ) -> Self {
        Self {
            project_id,
            props,
            responders,
            answers_for: OnceCell::new(),
        }
    }

    /// `None` for an API key, and where it cannot be told: no row is then marked as theirs.
    async fn answers_for(&self) -> Option<&Responder> {
        self.answers_for.get_or_init(|| self.ask()).await.as_ref()
    }

    async fn ask(&self) -> Option<Responder> {
        let person = Uuid::parse_str(self.props.signed_in_person()?.trim()).ok()?;
        let project = Uuid::parse_str(self.project_id).ok()?;
        let answered = self.responders?.responder(person, &[project]).await;
        answered
            .inspect_err(|error| {
                tracing::warn!(%error, "Home cannot tell what its reader answers for, and marks no row as theirs.");
            })
            .ok()
    }
}

/// Whose the rows `ids` of `table` are, by their ids: `owners`, as far as the reader may read
/// them, and `isYours`. A row nothing is known of is there without either, never as nobody's.
pub(super) async fn whose_rows(
    service: &PgService,
    table: &'static PgTableDescriptor,
    ids: &[Uuid],
    reader: &Reader<'_>,
) -> Map<String, Value> {
    let Some(entry) = OwnerTableRegistry::get(table.table_name).filter(|_| !ids.is_empty()) else {
        return Map::new();
    };
    let (owners, theirs) = tokio::join!(
        owners_of(service, entry, ids, reader.props),
        theirs_among(service, table, ids, reader),
    );
    let mut owners = told(owners, "Home cannot tell who owns a row.");
    let theirs = told(theirs, "Home cannot tell which rows are its reader's.").unwrap_or_default();
    ids.iter()
        .map(|id| {
            let mut whose = Map::new();
            if let Some(owners) = &mut owners {
                let owned_by = owners.remove(id).unwrap_or_default();
                whose.insert("owners".to_string(), Value::Array(owned_by));
            }
            if theirs.contains(id) {
                whose.insert("isYours".to_string(), json!(true));
            }
            (id.to_string(), Value::Object(whose))
        })
        .collect()
}

/// What was read; `None` where the reader may not read it or, with a word in the log, where it
/// failed. Home shows its rows without it.
fn told<T>(read: Result<T, DbError>, without: &str) -> Option<T> {
    read.inspect_err(|error| {
        if !is_permission_refusal(error) {
            tracing::warn!(%error, "{without}");
        }
    })
    .ok()
}

/// The owners of each of the rows `ids`, people before teams, as the lists show them.
async fn owners_of(
    service: &PgService,
    entry: OwnerTableEntry,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashMap<Uuid, Vec<Value>>, DbError> {
    let key = entry.fk_column;
    let read = |owner_table, owner: &'static str, columns: Value| async move {
        let table = db_table(owner_table)?;
        let mut find_by = FindBy::new(json_object([(key, among(ids))]), props.clone());
        find_by.select = Some(json_object([(key, json!(true)), (owner, columns)]));
        let rows = service.find_with(table, find_by).await?.rows;
        Ok::<_, DbError>(rows.into_iter().filter_map(move |row| {
            let id = extract_uuid(row.get(key)?).ok()?;
            let owner_row = encode_row_for_wire(table, row).remove(owner)?;
            (!owner_row.is_null()).then(|| (id, json!({ "kind": owner, (owner): owner_row })))
        }))
    };
    let person = json!({ "_id": true, "name": true, "email": true, "profilePictureId": true });
    let team = json!({ "_id": true, "name": true });
    let (people, teams) = tokio::try_join!(
        read(entry.owner_user_table, "user", person),
        read(entry.owner_team_table, "team", team),
    )?;
    let mut owners: HashMap<Uuid, Vec<Value>> = HashMap::new();
    for (id, owner) in people.chain(teams) {
        owners.entry(id).or_default().push(owner);
    }
    Ok(owners)
}

/// Those of the rows `ids` that the reader answers for.
async fn theirs_among(
    service: &PgService,
    table: &'static PgTableDescriptor,
    ids: &[Uuid],
    reader: &Reader<'_>,
) -> Result<HashSet<Uuid>, DbError> {
    let theirs = reader
        .answers_for()
        .await
        .and_then(|responder| WhoseRecord::of(table.table_name, Whose::Theirs, responder.clone()));
    let Some(theirs) = theirs else {
        return Ok(HashSet::new());
    };
    let mut find_by = FindBy::new(json_object([("_id", among(ids))]), reader.props.clone());
    find_by.select = Some(json_object([("_id", json!(true))]));
    find_by.narrowed_by.push(ScopePredicate::Whose(theirs));
    let rows = service.find_with(table, find_by).await?.rows;
    Ok(rows.iter().filter_map(id_of).collect())
}

/// A row's own id.
pub(super) fn id_of(row: &Map<String, Value>) -> Option<Uuid> {
    extract_uuid(row.get("_id")?).ok()
}

fn among(ids: &[Uuid]) -> Value {
    includes_value(&ids.iter().map(Uuid::to_string).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboards_integrations::test_project::{InTeam, TestProject, TestResult};

    /// A part of Home, as `reader` gets it.
    async fn part(project: &TestProject, name: &str, reader: &Reader<'_>) -> TestResult<Value> {
        Ok(read_home_overview_part_pg(&project.service(), name, None, reader).await?)
    }

    fn listed(part: &Value) -> Vec<Value> {
        let items = part["items"].as_array().into_iter().flatten();
        items.map(|item| item["_id"].clone()).collect()
    }

    fn whose(part: &Value, row: Uuid) -> &Value {
        &part["whose"][row.to_string()]
    }

    fn team(id: Uuid, name: &str) -> Value {
        json!({ "kind": "team", "team": { "_id": id.to_string(), "name": name } })
    }

    /// What nobody has picked up comes before what somebody has, however old it is, and every row
    /// shown says who owns it and whether it is its reader's.
    #[tokio::test]
    async fn home_lists_what_waits_first_and_says_whose_each_row_is_live() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = TestProject::new(&pool).await?;
        let (created, acknowledged) = (project.created, project.acknowledged);
        let nobodys = project.alert("Alert", created, None).await?;
        let another_teams = project
            .alert("Alert", created, Some(project.another_team))
            .await?;
        let mut picked_up = Vec::new();
        for owner in [None, None, None, Some(project.team)] {
            picked_up.push(project.alert("Alert", acknowledged, owner).await?);
        }
        project
            .add(
                "AlertOwnerUser",
                &[
                    ("alertId", picked_up[2].to_string()),
                    ("userId", project.person.to_string()),
                ],
            )
            .await?;

        let responders = InTeam(Some(project.team));
        let (id, member) = (project.id.to_string(), project.reader_here("ProjectMember"));
        let reader = Reader::new(&id, &member, Some(&responders));
        let alerts = part(&project, "activeAlerts", &reader).await?;
        let shown = [
            another_teams,
            nobodys,
            picked_up[3],
            picked_up[2],
            picked_up[1],
        ];
        assert_eq!(listed(&alerts), shown.map(|row| json!(row.to_string())));
        assert_eq!(alerts["count"], 6);
        assert_eq!(
            alerts["items"][0]["currentAlertState"]["isCreatedState"],
            true
        );
        assert_eq!(
            alerts["items"][2]["currentAlertState"]["isCreatedState"],
            false
        );

        assert_eq!(whose(&alerts, nobodys), &json!({ "owners": [] }));
        assert_eq!(
            whose(&alerts, another_teams),
            &json!({ "owners": [team(project.another_team, "Search")] })
        );
        assert_eq!(
            whose(&alerts, picked_up[3]),
            &json!({ "owners": [team(project.team, "Checkout")], "isYours": true })
        );
        let own = whose(&alerts, picked_up[2]);
        assert_eq!(own["isYours"], true);
        assert_eq!(own["owners"][0]["kind"], "user");
        assert_eq!(
            own["owners"][0]["user"]["email"]["value"],
            "ana@example.test"
        );
        // Only of the rows shown.
        assert_eq!(whose(&alerts, picked_up[0]), &Value::Null);
        Ok(())
    }

    /// A monitor says whose it is by its owners, as an alert does.
    #[tokio::test]
    async fn a_monitor_that_is_down_says_whose_it_is_live() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = TestProject::new(&pool).await?;
        let slug = || ("slug", Uuid::new_v4().to_string());
        let named = |name: &str| ("name", name.to_string());
        let down = [
            named("Offline"),
            slug(),
            ("color", "#ef4444".to_string()),
            ("priority", 2.to_string()),
            ("isOperationalState", false.to_string()),
        ];
        let status = project.add("MonitorStatus", &down).await?;
        let monitor = [
            named("Checkout API"),
            slug(),
            ("monitorType", "API".to_string()),
            ("currentMonitorStatusId", status.to_string()),
        ];
        let monitor = project.add("Monitor", &monitor).await?;
        let owner = [
            ("monitorId", monitor.to_string()),
            ("teamId", project.team.to_string()),
        ];
        project.add("MonitorOwnerTeam", &owner).await?;

        let responders = InTeam(Some(project.team));
        let (id, member) = (project.id.to_string(), project.reader_here("ProjectMember"));
        let reader = Reader::new(&id, &member, Some(&responders));
        let monitors = part(&project, "notOperationalMonitors", &reader).await?;
        assert_eq!(listed(&monitors), [json!(monitor.to_string())]);
        assert_eq!(
            whose(&monitors, monitor),
            &json!({ "owners": [team(project.team, "Checkout")], "isYours": true })
        );
        Ok(())
    }

    /// The rows are there for whoever may read them: without their owners for a role that may not
    /// read those, and without a mark for an API key or while the server cannot tell.
    #[tokio::test]
    async fn a_row_never_says_more_of_its_owners_than_its_reader_may_know_live() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = TestProject::new(&pool).await?;
        let alert = project
            .alert("Alert", project.created, Some(project.team))
            .await?;
        let id = project.id.to_string();
        let answers = InTeam(Some(project.team));
        let cannot_tell = InTeam(None);

        let alerts_alone = project.reader_here("ReadAlert");
        let reader = Reader::new(&id, &alerts_alone, Some(&answers));
        let alerts = part(&project, "activeAlerts", &reader).await?;
        assert_eq!(listed(&alerts), [json!(alert.to_string())]);
        assert_eq!(whose(&alerts, alert), &json!({ "isYours": true }));

        let member = project.reader_here("ProjectMember");
        let key = InteractionProps {
            api_key_name: Some("Deploy bot".to_string()),
            ..member.clone()
        };
        let owned = json!({ "owners": [team(project.team, "Checkout")] });
        for reader in [
            Reader::new(&id, &key, Some(&answers)),
            Reader::new(&id, &member, Some(&cannot_tell)),
            Reader::new(&id, &member, None),
        ] {
            let alerts = part(&project, "activeAlerts", &reader).await?;
            assert_eq!(whose(&alerts, alert), &owned);
        }
        Ok(())
    }
}
