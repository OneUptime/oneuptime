//! A monitor's Dependencies page: while a monitor it depends on is down, it opens nothing. Three
//! that depend on each other in a circle and go down together would page nobody, so an update
//! that closes one is refused (`MonitorService.validateDependencyConfiguration`).

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

const CIRCLE: &str = "This dependency would create a cycle: one of the selected monitors (or a monitor it depends on) already depends on this monitor.";
const ITSELF: &str = "A monitor cannot depend on itself.";
const TOO_DEEP: &str = "Monitor dependency chains deeper than 32 levels are not supported.";

/// The project's operational status.
async fn status(server: &Server) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState") VALUES ($1::uuid, 1, $2::uuid, 'Operational', $1, '#00ff00', 1, TRUE)"#,
            &[&id, &server.project],
        )
        .await?;
    Ok(id)
}

/// Monitors in `status`, each of which depends on the one before it.
async fn chain(server: &Server, status: &str, length: usize) -> TestResult<Vec<String>> {
    let mut chain: Vec<String> = Vec::new();
    for _ in 0..length {
        let id = Uuid::new_v4().to_string();
        server
            .run(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId") VALUES ($1::uuid, 1, $2::uuid, 'As it was', $1, 'Manual', $3::uuid)"#,
                &[&id, &server.project, status],
            )
            .await?;
        if let Some(parent) = chain.last() {
            depends(server, &id, parent).await?;
        }
        chain.push(id);
    }
    Ok(chain)
}

/// Stores that `monitor` depends on `parent`, as an older version saved it: with no check.
async fn depends(server: &Server, monitor: &str, parent: &str) -> TestResult {
    let sql = r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1::uuid, $2::uuid)"#;
    server.run(sql, &[monitor, parent]).await
}

/// The name and the parents `monitor` is stored with.
async fn stored(server: &Server, monitor: &str) -> TestResult<(String, Vec<String>)> {
    let sql = r#"SELECT m."name", ARRAY(SELECT d."dependsOnMonitorId"::text FROM "MonitorDependency" d WHERE d."monitorId" = m."_id" ORDER BY 1) FROM "Monitor" m WHERE m."_id" = $1::uuid"#;
    let row = sqlx::query_as(sql).bind(monitor);
    Ok(row.fetch_one(&server.pool).await?)
}

/// What the API answers to an update of `monitor` that also gives it a new name.
async fn update(
    server: &Server,
    caller: &Caller,
    monitor: &str,
    mut body: Value,
) -> TestResult<(StatusCode, Value)> {
    body["data"]["name"] = json!("Renamed");
    let path = format!("/monitor/{monitor}");
    server.ask(caller, Method::PUT, &path, body).await
}

/// Each way to say that a monitor depends on `parent`, by the whole list or by the entry.
fn sayings(parent: &str) -> [Value; 5] {
    let capitals = parent.to_uppercase();
    [
        json!({ "data": { "dependsOnMonitors": [{ "_id": parent }] } }),
        json!({ "data": { "dependsOnMonitors": [{ "_id": capitals }] } }),
        json!({ "data": { "dependsOnMonitors": [capitals] } }),
        json!({ "data": {}, "addToList": { "dependsOnMonitors": [parent] } }),
        json!({ "data": {}, "addToList": { "dependsOnMonitors": [{ "_id": capitals }] } }),
    ]
}

#[tokio::test]
async fn an_update_that_closes_a_circle_is_refused_and_saves_nothing() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let status = status(&server).await?;
    // The API waits for its database, the database for the network.
    let monitors = chain(&server, &status, 3).await?;
    let [network, database, api] = monitors.as_slice() else {
        return Err("not three monitors".into());
    };
    let lone = &chain(&server, &status, 1).await?[0];

    for (monitor, parent, message) in [
        // Two, three, and one alone.
        (database, api, CIRCLE),
        (network, api, CIRCLE),
        (network, network, ITSELF),
        (database, database, ITSELF),
        (lone, lone, ITSELF),
    ] {
        let before = stored(&server, monitor).await?;
        for body in sayings(parent) {
            let answer = update(&server, &owner, monitor, body.clone()).await?;
            let refused = (StatusCode::BAD_REQUEST, json!({ "error": message }));
            assert_eq!(answer, refused, "{body}");
            assert_eq!(stored(&server, monitor).await?, before, "{body}");
        }
    }

    // A second parent for the topmost one, and one parent two monitors share, close none.
    for (monitor, parent, parents) in [
        (network, lone, vec![lone]),
        (api, lone, vec![database, lone]),
    ] {
        let body = json!({ "data": {}, "addToList": { "dependsOnMonitors": [parent] } });
        let (status, answer) = update(&server, &owner, monitor, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let mut parents: Vec<String> = parents.into_iter().cloned().collect();
        parents.sort();
        let renamed = ("Renamed".to_string(), parents);
        assert_eq!(stored(&server, monitor).await?, renamed);
    }
    Ok(())
}

/// Also out of a circle an older version saved, one parent after the other.
#[tokio::test]
async fn parents_are_taken_away_whatever_is_left() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let status = status(&server).await?;
    let monitors = chain(&server, &status, 3).await?;
    let [network, database, api] = monitors.as_slice() else {
        return Err("not three monitors".into());
    };
    let others = chain(&server, &status, 1).await?;
    let others = [&others[0], &chain(&server, &status, 1).await?[0]];
    depends(&server, network, api).await?;
    for other in others {
        depends(&server, network, other).await?;
    }

    // What closes the circle is still in the list a new parent is added to.
    let added = json!({ "data": {}, "addToList": { "dependsOnMonitors": [database] } });
    let answer = update(&server, &owner, network, added).await?;
    let refused = (StatusCode::BAD_REQUEST, json!({ "error": CIRCLE }));
    assert_eq!(answer, refused);

    for (body, left) in [
        (
            json!({ "data": { "dependsOnMonitors": [api, others[0]] } }),
            vec![api, others[0]],
        ),
        (
            json!({ "data": {}, "removeFromList": { "dependsOnMonitors": [others[0]] } }),
            vec![api],
        ),
        (json!({ "data": { "dependsOnMonitors": [] } }), vec![]),
    ] {
        let (status, answer) = update(&server, &owner, network, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let mut left: Vec<String> = left.into_iter().cloned().collect();
        left.sort();
        assert_eq!(stored(&server, network).await?.1, left);
    }

    // The circle is open now, so the other way round is no circle either.
    for (monitor, parents) in [(api, json!([])), (network, json!([{ "_id": api }]))] {
        let body = json!({ "data": { "dependsOnMonitors": parents } });
        let (status, answer) = update(&server, &owner, monitor, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let (_, parents) = stored(&server, network).await?;
    assert_eq!(parents, std::slice::from_ref(api));
    Ok(())
}

#[tokio::test]
async fn a_chain_has_thirty_two_levels_at_most() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let status = status(&server).await?;
    let above = chain(&server, &status, 33).await?;
    let monitor = &chain(&server, &status, 1).await?[0];
    let on = |parent: &String| json!({ "data": { "dependsOnMonitors": [parent] } });

    let answer = update(&server, &owner, monitor, on(&above[32])).await?;
    let refused = (StatusCode::BAD_REQUEST, json!({ "error": TOO_DEEP }));
    assert_eq!(answer, refused);
    let untouched = ("As it was".to_string(), Vec::new());
    assert_eq!(stored(&server, monitor).await?, untouched);

    let (status, answer) = update(&server, &owner, monitor, on(&above[31])).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let saved = ("Renamed".to_string(), vec![above[31].clone()]);
    assert_eq!(stored(&server, monitor).await?, saved);
    Ok(())
}
