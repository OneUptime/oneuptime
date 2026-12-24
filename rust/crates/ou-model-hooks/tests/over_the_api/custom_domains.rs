//! The address a status page or a dashboard answers at with a domain of the project is worked out
//! when the domain is added, and never again. So its subdomain is fixed from then on, as a form's
//! is: one that would be another address is refused, where it was saved and changed nothing.

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use ou_db_pg::{find_table, DbError, InteractionProps, UpdateBy};
use serde_json::{json, Map, Value};

/// A table of custom domains, and what somebody is told who changes a subdomain in it.
struct Kind {
    table: &'static str,
    path: &'static str,
    parent: (&'static str, &'static str),
    refusal: &'static str,
}

const KINDS: [Kind; 2] = [
    Kind {
        table: "StatusPageDomain",
        path: "/status-page-domain",
        parent: ("/status-page", "statusPageId"),
        refusal: "A status page domain's subdomain cannot be changed. Add the domain you want, then delete this one.",
    },
    Kind {
        table: "DashboardDomain",
        path: "/dashboard-domain",
        parent: ("/dashboard", "dashboardId"),
        refusal: "A dashboard domain's subdomain cannot be changed. Add the domain you want, then delete this one.",
    },
];

/// A verified domain of the project.
async fn domain(server: &Server, name: &str) -> TestResult<String> {
    let id = uuid::Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText", "isVerified") VALUES ($1::uuid, 1, $2::uuid, $3, $1, 'text', true)"#,
            &[&id, &server.project, name],
        )
        .await?;
    Ok(id)
}

/// The subdomain and the address the project's custom domains of `kind` have, by address.
async fn stored(server: &Server, kind: &Kind) -> TestResult<Vec<(String, String)>> {
    let sql = format!(
        r#"SELECT "subdomain", "fullDomain" FROM "{}" WHERE "projectId" = $1::uuid ORDER BY "fullDomain""#,
        kind.table
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&server.project)
        .fetch_all(&server.pool)
        .await?)
}

/// Whether the custom domain `path` takes `data` from `caller`, or is refused with `refusal`.
async fn takes(
    server: &Server,
    caller: &Caller,
    (path, refusal): (&str, &str),
    data: Value,
) -> TestResult<bool> {
    let asked = json!({ "data": data });
    let (status, answer) = server.ask(caller, Method::PUT, path, asked).await?;
    if status == StatusCode::OK {
        return Ok(true);
    }
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, json!({ "error": refusal }))
    );
    Ok(false)
}

#[tokio::test]
async fn a_custom_domain_keeps_the_subdomain_of_its_address() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let org = domain(&server, "example.org").await?;
    let eu = domain(&server, "eu.example.org").await?;
    for (index, kind) in KINDS.iter().enumerate() {
        let (parent_path, parent) = kind.parent;
        let name = json!({ "name": "Public" });
        let page = server.create(&owner, parent_path, name).await?;
        let host = format!("help{index}");
        let address = format!("{host}.eu.example.org");
        let custom_domain = json!({ parent: page, "domainId": eu, "subdomain": host });
        let id = server.create(&owner, kind.path, custom_domain).await?;
        let path = format!("{}/{id}", kind.path);
        let at = (path.as_str(), kind.refusal);
        let is = |subdomain: &str| vec![(subdomain.to_string(), address.clone())];

        for other in ["status", "@", &format!("{host}.eu")] {
            let data = json!({ "subdomain": other });
            assert!(!takes(&server, &owner, at, data).await?, "{other}");
        }
        assert_eq!(stored(&server, kind).await?, is(&host));

        // The one it has, however it is written, with another change beside it.
        let same = format!(" {} ", host.to_uppercase());
        let data = json!({ "subdomain": same, "isCustomCertificate": false });
        assert!(takes(&server, &owner, at, data).await?);
        assert_eq!(stored(&server, kind).await?, is(&host));

        // One that was changed while that was still saved: it can be saved as it is, and get the
        // subdomain of its address back, but no third one.
        let change = format!(
            r#"UPDATE "{}" SET "subdomain" = 'status' WHERE "_id" = $1::uuid"#,
            kind.table
        );
        sqlx::query(sqlx::AssertSqlSafe(change))
            .bind(&id)
            .execute(&server.pool)
            .await?;
        assert!(takes(&server, &owner, at, json!({ "subdomain": "status" })).await?);
        assert!(!takes(&server, &owner, at, json!({ "subdomain": "third" })).await?);
        assert_eq!(stored(&server, kind).await?, is("status"));
        assert!(takes(&server, &owner, at, json!({ "subdomain": host })).await?);
        assert_eq!(stored(&server, kind).await?, is(&host));

        // Several in one update: each by its own address, and all of them or none.
        let table = find_table(kind.table).ok_or("no table")?;
        let service = server.service();
        let all_get_it = || {
            let project = json!({ "_type": "ObjectID", "value": server.project });
            let mut update = UpdateBy::new(
                Map::from_iter([("projectId".to_string(), project)]),
                Map::from_iter([("subdomain".to_string(), json!(host))]),
                InteractionProps::root(),
            );
            update.limit = 10;
            service.update_by(table, update)
        };
        let same = json!({ parent: page, "domainId": org, "subdomain": host });
        server.create(&owner, kind.path, same).await?;
        assert_eq!(all_get_it().await?, 2);
        let other = format!("other{index}");
        let another = json!({ parent: page, "domainId": org, "subdomain": other });
        server.create(&owner, kind.path, another).await?;
        let refused = all_get_it().await;
        assert!(
            matches!(&refused, Err(DbError::BadData(message)) if message == kind.refusal),
            "{refused:?}"
        );
        let as_before = [
            (host.clone(), address.clone()),
            (host.clone(), format!("{host}.example.org")),
            (other.clone(), format!("{other}.example.org")),
        ];
        assert_eq!(stored(&server, kind).await?, as_before);
    }
    Ok(())
}
