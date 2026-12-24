//! Who "me" and "my teams" are in a filter by who owns the records (#18723): the person who asks,
//! and the teams they are in. An API key and the master key are no person, nor is a workflow, and
//! each is told to name the people and the teams: in a list, a count and a grouped count, and in a
//! change and a delete of what a filter finds.

use crate::server::{allow, Caller, Server, TestResult, SECRET};
use http::{Method, StatusCode};
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, UpdateBy, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const NO_PERSON: &str = "\"owners\" with me names the person asking, and this request is not made by a signed-in person (an API key is none). Name the people by their IDs, in userIds.";
const NO_TEAMS: &str = "\"owners\" with myTeams names the teams the person asking is a member of in the project, and this request has none to read: it is not made by a signed-in person in one project. Name the teams by their IDs, in teamIds.";

/// The services of the project, by whom each is owned.
const MINE: &str = "Mine";
const NOBODYS: &str = "Nobody's";
const OUR_TEAMS: &str = "Our team's";
const THE_ADMINS: &str = "The admin's";

struct Scene {
    server: Server,
    person: Caller,
    /// The server's admin, who is in no team of the project.
    admin: Caller,
    key: Caller,
    master_key: Caller,
}

fn owned_by(mut filter: Value) -> Value {
    filter["_type"] = json!("OwnedBy");
    filter
}

impl Scene {
    async fn new() -> TestResult<Option<Self>> {
        let Some(server) = Server::start().await? else {
            return Ok(None);
        };
        let team = server.team(&[allow("ProjectOwner", &[])]).await?;
        let person = server.member_of(&team).await?;
        let admin = server.person(true).await?;

        for name in [MINE, NOBODYS, OUR_TEAMS, THE_ADMINS] {
            let service = json!({ "name": name, "slug": name });
            let service = server.row("Service", service).await?;
            let (owners, column, owner) = match name {
                MINE => ("ServiceOwnerUser", "userId", &person.id),
                THE_ADMINS => ("ServiceOwnerUser", "userId", &admin.id),
                OUR_TEAMS => ("ServiceOwnerTeam", "teamId", &team),
                _ => continue,
            };
            let owner = json!({ "serviceId": service, column: owner });
            server.row(owners, owner).await?;
        }

        let made = json!({ "data": { "name": "CI", "expiresAt": "2100-01-01T00:00:00Z" } });
        let (status, made) = server.ask(&person, Method::POST, "/api-key", made).await?;
        assert_eq!(status, StatusCode::OK, "{made}");
        let id = made["_id"].as_str().ok_or("no id")?;
        let key = Caller::with_key(id, made["apiKey"]["value"].as_str().ok_or("no key")?);
        let reads = json!({ "apiKeyId": id, "permission": "Viewer" });
        server.create(&person, "/api-key-permission", reads).await?;

        let master_key = Uuid::new_v4().to_string();
        server
            .run(
                r#"INSERT INTO "GlobalConfig" ("_id", "version", "isMasterApiKeyEnabled", "masterApiKey")
                   VALUES ('00000000-0000-0000-0000-000000000000', 1, true, encode(sha256(convert_to($1 || $2, 'UTF8')), 'hex'))"#,
                &[SECRET, &master_key],
            )
            .await?;
        let master_key = Caller::with_key(&admin.id, &master_key);
        Ok(Some(Self {
            server,
            person,
            admin,
            key,
            master_key,
        }))
    }

    /// The names of the services that `filter` finds for `caller`, or the words it is refused
    /// with: the list's, which the count and the grouped count agree with.
    async fn found(
        &self,
        caller: &Caller,
        filter: &Value,
    ) -> TestResult<Result<Vec<String>, String>> {
        let query = json!({ "owners": filter });
        let by_name =
            json!({ "query": query, "select": { "name": true }, "sort": { "name": "ASC" } });
        let grouped = json!({ "query": query, "groupBy": ["isArchived"] });
        let ask = |path, body| self.server.ask(caller, Method::POST, path, body);
        let (status, list) = ask("/service/get-list", by_name).await?;
        let count = ask("/service/count", json!({ "query": query })).await?;
        let groups = ask("/service/count-by-group", grouped).await?;
        if status != StatusCode::OK {
            let refusal = (StatusCode::BAD_REQUEST, list);
            assert_eq!([&refusal, &count], [&groups; 2]);
            let words = refusal.1["error"].as_str().ok_or("no words")?;
            return Ok(Err(words.to_string()));
        }
        let names: Vec<String> = list["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|service| service["name"].as_str())
            .map(str::to_string)
            .collect();
        assert_eq!(count, (StatusCode::OK, json!({ "count": names.len() })));
        let in_groups = groups.1["groups"].as_array().into_iter().flatten();
        let in_groups: u64 = in_groups.filter_map(|group| group["count"].as_u64()).sum();
        assert_eq!(in_groups, names.len() as u64, "{}", groups.1);
        Ok(Ok(names))
    }

    /// `props`, as somebody who may do everything in the project.
    fn as_owner(&self, mut props: InteractionProps) -> InteractionProps {
        let project = self.server.project.clone();
        let everything = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            ..UserTenantAccessPermission::default()
        };
        props.tenant_id = Some(project.clone());
        props
            .user_tenant_access_permission
            .insert(project, everything);
        props
    }

    /// Describes what `filter` finds, as `props`: how many services that is.
    async fn describe(&self, filter: &Value, props: &InteractionProps) -> Result<u64, DbError> {
        let query = Map::from_iter([("owners".to_string(), filter.clone())]);
        let description = Map::from_iter([("description".to_string(), json!("Cleaned up"))]);
        let services = find_table("Service").ok_or(DbError::Failed("no Service".to_string()))?;
        let change = UpdateBy::new(query, description, props.clone());
        self.server.service().update_by(services, change).await
    }

    async fn delete(&self, filter: &Value, props: &InteractionProps) -> Result<u64, DbError> {
        let query = Map::from_iter([("owners".to_string(), filter.clone())]);
        let services = find_table("Service").ok_or(DbError::Failed("no Service".to_string()))?;
        let delete = DeleteBy::new(query, props.clone());
        self.server.service().delete_by(services, delete).await
    }

    /// The services as they were made.
    async fn untouched(&self) -> TestResult<i64> {
        self.server
            .count(
                r#"SELECT count(*) FROM "Service"
                   WHERE "projectId" = $1::uuid AND "description" IS NULL AND "deletedAt" IS NULL"#,
            )
            .await
    }
}

#[tokio::test]
async fn me_and_my_teams_are_a_persons_and_not_a_keys() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let admin = &scene.admin.id;
    let names = |found: &[&str]| found.iter().map(ToString::to_string).collect::<Vec<_>>();
    for (filter, found) in [
        (json!({ "me": true }), vec![MINE]),
        (
            json!({ "match": "NoneOf", "me": true }),
            vec![NOBODYS, OUR_TEAMS, THE_ADMINS],
        ),
        (json!({ "myTeams": true }), vec![OUR_TEAMS]),
        (
            json!({ "match": "NoneOf", "myTeams": true }),
            vec![MINE, NOBODYS, THE_ADMINS],
        ),
        (
            json!({ "match": "NoneOf", "me": true, "myTeams": true }),
            vec![NOBODYS, THE_ADMINS],
        ),
        (
            json!({ "match": "AnyOwner" }),
            vec![MINE, OUR_TEAMS, THE_ADMINS],
        ),
        (json!({ "match": "NoOwner" }), vec![NOBODYS]),
        (json!({ "userIds": [admin] }), vec![THE_ADMINS]),
        (
            json!({ "match": "NoneOf", "userIds": [admin] }),
            vec![MINE, NOBODYS, OUR_TEAMS],
        ),
    ] {
        let filter = owned_by(filter);
        let found = names(&found);
        let told = scene.found(&scene.person, &filter).await?;
        assert_eq!(told, Ok(found.clone()), "{filter}");

        let for_a_key = if filter["me"] == true {
            Err(NO_PERSON.to_string())
        } else if filter["myTeams"] == true {
            Err(NO_TEAMS.to_string())
        } else {
            Ok(found)
        };
        for key in [&scene.key, &scene.master_key] {
            assert_eq!(scene.found(key, &filter).await?, for_a_key, "{filter}");
        }
    }

    // The admin is a person, signed in, whose teams are none.
    for (filter, found) in [
        (json!({ "me": true }), vec![THE_ADMINS]),
        (json!({ "myTeams": true }), vec![]),
        (
            json!({ "match": "NoneOf", "myTeams": true }),
            vec![MINE, NOBODYS, OUR_TEAMS, THE_ADMINS],
        ),
    ] {
        let filter = owned_by(filter);
        let told = scene.found(&scene.admin, &filter).await?;
        assert_eq!(told, Ok(names(&found)), "{filter}");
    }
    Ok(())
}

#[tokio::test]
async fn a_filter_by_owners_that_cannot_be_read_is_refused() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let ids = |count| -> Vec<Uuid> { (0..count).map(|_| Uuid::new_v4()).collect() };
    for (filter, refusal) in [
        (
            json!({ "match": "NoneOf" }),
            "\"owners\" with match NoneOf names at least one person (userIds, or me for the person asking) or team (teamIds, or myTeams for their teams).",
        ),
        (
            json!({ "match": "NoOwner", "me": true }),
            "\"owners\" with match NoOwner asks whether a record has owners at all, so it names no people or teams.",
        ),
        (
            json!({ "match": "NoneOf", "me": "true", "userIds": ids(1) }),
            "\"me\" of \"owners\" in the query is true or false, not \"true\".",
        ),
        (
            json!({ "userIds": ids(600), "teamIds": ids(401) }),
            "\"owners\" names at most 1000 people and teams together.",
        ),
    ] {
        let filter = owned_by(filter);
        for caller in [&scene.person, &scene.key, &scene.master_key] {
            let told = scene.found(caller, &filter).await?;
            assert_eq!(told, Err(refusal.to_string()));
        }
    }
    let most = owned_by(json!({ "userIds": ids(600), "teamIds": ids(400) }));
    assert_eq!(scene.found(&scene.person, &most).await?, Ok(Vec::new()));
    Ok(())
}

/// The API changes and deletes one record at a time; a workflow's step does it by a filter.
#[tokio::test]
async fn what_is_not_mine_is_changed_and_deleted_for_a_person_alone() -> TestResult {
    let Some(scene) = Scene::new().await? else {
        return Ok(());
    };
    let project = &scene.server.project;
    let key = InteractionProps::for_api_key(project, &scene.key.id, Some("CI"));
    let master_key = InteractionProps {
        api_key_name: Some("Master API Key".to_string()),
        ..InteractionProps::master_admin(Some(&scene.admin.id))
    };
    let workflow = InteractionProps {
        user_type: UserType::Workflow,
        workflow_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::public()
    };
    let not_mine = owned_by(json!({ "match": "NoneOf", "me": true }));
    let not_ours = owned_by(json!({ "match": "NoneOf", "myTeams": true }));
    for props in [key, master_key, workflow] {
        let props = scene.as_owner(props);
        for (filter, words) in [(&not_mine, NO_PERSON), (&not_ours, NO_TEAMS)] {
            let refused = Err(DbError::BadData(words.to_string()));
            assert_eq!(scene.describe(filter, &props).await, refused);
            assert_eq!(scene.delete(filter, &props).await, refused);
        }
    }
    assert_eq!(scene.untouched().await?, 4);

    let person = InteractionProps::for_user(&scene.person.id, Some(project));
    let person = scene.as_owner(person);
    assert_eq!(scene.describe(&not_mine, &person).await, Ok(3));
    assert_eq!(scene.untouched().await?, 1);
    Ok(())
}
