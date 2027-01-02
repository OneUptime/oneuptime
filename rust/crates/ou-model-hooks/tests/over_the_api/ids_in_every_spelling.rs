//! An ID has more than one spelling, and the database reads them all. Whichever a request uses, a
//! record of another project is not there for it, and one of its own is taken and is stored as
//! every other.

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use ou_testkit::spellings_of_an_id;
use serde_json::{json, Value};
use uuid::Uuid;

/// The team, the label and the on-call schedule of a customer of their own.
async fn of_another_customer(server: &Server) -> TestResult<[String; 3]> {
    let project = Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
            &[&project],
        )
        .await?;
    let ids = [(); 3].map(|()| Uuid::new_v4().to_string());
    for (id, sql) in ids.iter().zip([
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Payments', $1)"#,
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1::uuid, 1, $2::uuid, 'Payments', $1, '#000000')"#,
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Payments', $1)"#,
    ]) {
        server.run(sql, &[id, &project]).await?;
    }
    Ok(ids)
}

#[tokio::test]
async fn another_customers_record_is_not_there_however_its_id_is_written() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let [team, label, schedule] = of_another_customer(&server).await?;
    let budget = "/telemetry-ingestion-team-label-budget";
    let log = "/on-call-duty-policy-time-log";
    let now = json!("2026-12-01T00:00:00Z");
    for (path, column, theirs, ours, mut data, refusal) in [
        (
            budget,
            "teamId",
            &team,
            server.named("Team").await?,
            json!({ "logsDailyIngestionBudgetInGB": 1 }),
            "That team is not in this project. Choose one of the project's teams.".to_string(),
        ),
        (
            budget,
            "labelId",
            &label,
            server
                .row("Label", json!({ "name": "Ours", "slug": "ours", "color": "#000000" }))
                .await?,
            json!({ "logsDailyIngestionBudgetInGB": 1 }),
            "That label is not in this project. Choose one of the project's labels.".to_string(),
        ),
        (
            log,
            "onCallDutyPolicyScheduleId",
            &schedule,
            server.named("OnCallDutyPolicySchedule").await?,
            json!({ "userId": owner.id, "startsAt": now }),
            format!("This on-call time log references records that are not in this project: On-Call Schedule \"{schedule}\". Please pick values from this project and try again."),
        ),
    ] {
        for (theirs, ours) in spellings_of_an_id(theirs).iter().zip(spellings_of_an_id(&ours)) {
            let typed = |id: &str| json!({ "_type": "ObjectID", "value": id });
            for (theirs, ours) in [(json!(theirs), json!(ours)), (typed(theirs), typed(&ours))] {
                data[column] = theirs;
                let sent = json!({ "data": data });
                let answer = server.ask(&owner, Method::POST, path, sent).await?;
                assert_eq!(
                    answer,
                    (StatusCode::BAD_REQUEST, json!({ "error": refusal })),
                    "{data}"
                );
                data[column] = ours;
                let id = server.create(&owner, path, data.clone()).await?;
                let (status, answer) = server
                    .ask(&owner, Method::DELETE, &format!("{path}/{id}"), Value::Null)
                    .await?;
                assert_eq!(status, StatusCode::OK, "{data} {answer}");
            }
        }
    }
    Ok(())
}
