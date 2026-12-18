//! Columns OneUptime keeps once a record exists (`ServerOwned.AfterCreate`) that whoever may
//! update the record may write all the same, as Node's API took them (#15362): a status page
//! subscription's status, as the dashboard's subscriber Edit and Unsubscribe write it, and the
//! details OneUptime keeps of an exception, a cluster and a fix pull request.

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use ou_model_hooks::resource_defaults::CONTACT_ALREADY_SUBSCRIBED_MESSAGE;
use serde_json::{json, Value};

/// A status page of the project.
async fn status_page(server: &Server) -> TestResult<String> {
    let id = uuid::Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Public', $1)"#,
            &[&id, &server.project],
        )
        .await?;
    Ok(id)
}

/// A subscriber of `page` at `email`, on and confirmed.
async fn subscriber(server: &Server, page: &str, email: &str) -> TestResult<String> {
    let id = uuid::Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId", "subscriberEmail", "isSubscriptionConfirmed", "isUnsubscribed") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, true, false)"#,
            &[&id, &server.project, page, email],
        )
        .await?;
    Ok(id)
}

/// Whether the subscriber `id` is cancelled, and whether it says when.
async fn cancelled(server: &Server, id: &str) -> TestResult<(bool, bool)> {
    let row = sqlx::query_as(
        r#"SELECT "isUnsubscribed", "unsubscribedAt" IS NOT NULL FROM "StatusPageSubscriber" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(&server.pool)
    .await?;
    Ok(row)
}

/// `PUT /api/<path>/<id>` with `data`, as `caller`.
async fn change(
    server: &Server,
    caller: &Caller,
    path: &str,
    id: &str,
    data: Value,
) -> TestResult<(StatusCode, Value)> {
    let path = format!("{path}/{id}");
    server
        .ask(caller, Method::PUT, &path, json!({ "data": data }))
        .await
}

/// `StatusPageSubscriberService.onBeforeUpdate` and `onUpdateSuccess`: a project member who sets
/// a subscriber's Status to Unsubscribed cancels it, and it says when; turning it back on clears
/// that date, but is refused in Node's words while another subscription of its page has its
/// contact, and the subscription stays cancelled.
#[tokio::test]
async fn a_subscriber_cancelled_by_the_team_says_when_and_is_turned_back_on_where_its_contact_is_free(
) -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let members = server.team(&[allow("ProjectMember", &[])]).await?;
    let member = server.member_of(&members).await?;
    let page = status_page(&server).await?;
    let ada = subscriber(&server, &page, "ada@example.com").await?;
    let bo = subscriber(&server, &page, "bo@example.com").await?;
    let path = "/status-page-subscriber";

    let unsubscribe = json!({ "isUnsubscribed": true });
    let (status, answer) = change(&server, &member, path, &ada, unsubscribe.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(cancelled(&server, &ada).await?, (true, true));
    assert_eq!(cancelled(&server, &bo).await?, (false, false));
    // Cancelling it again keeps when it was cancelled first.
    let stamped: String = sqlx::query_scalar(
        r#"SELECT "unsubscribedAt"::text FROM "StatusPageSubscriber" WHERE "_id" = $1::uuid"#,
    )
    .bind(&ada)
    .fetch_one(&server.pool)
    .await?;
    let (status, answer) = change(&server, &member, path, &ada, unsubscribe).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let again: String = sqlx::query_scalar(
        r#"SELECT "unsubscribedAt"::text FROM "StatusPageSubscriber" WHERE "_id" = $1::uuid"#,
    )
    .bind(&ada)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(again, stamped);

    // Ada signs up again, however her address is written: her old subscription stays off.
    let anew = subscriber(&server, &page, "Ada@Example.com").await?;
    let subscribe = json!({ "isUnsubscribed": false });
    let (status, answer) = change(&server, &member, path, &ada, subscribe.clone()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer,
        json!({ "error": CONTACT_ALREADY_SUBSCRIBED_MESSAGE })
    );
    assert_eq!(cancelled(&server, &ada).await?, (true, true));

    server
        .run(
            r#"DELETE FROM "StatusPageSubscriber" WHERE "_id" = $1::uuid"#,
            &[&anew],
        )
        .await?;
    let (status, answer) = change(&server, &member, path, &ada, subscribe).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(cancelled(&server, &ada).await?, (false, false));
    Ok(())
}

/// What OneUptime keeps of an exception, a Kubernetes cluster and a fix pull request is written
/// as sent by whoever may update it, as Node's services took it.
#[tokio::test]
async fn the_details_oneuptime_keeps_are_written_as_sent_by_whoever_may_update_them() -> TestResult
{
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let admins = server.team(&[allow("ProjectAdmin", &[])]).await?;
    let admin = server.member_of(&admins).await?;
    let [exception, cluster, pull_request] = [(); 3].map(|_| uuid::Uuid::new_v4().to_string());
    server
        .run(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "message", "occuranceCount") VALUES ($1::uuid, 1, $2::uuid, $1::uuid, 'Timeout', 41)"#,
            &[&exception, &server.project],
        )
        .await?;
    server
        .run(
            r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier") VALUES ($1::uuid, 1, $2::uuid, 'Production', $1, 'prod-eu')"#,
            &[&cluster, &server.project],
        )
        .await?;
    server
        .run(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "title", "pullRequestState") VALUES ($1::uuid, 1, $2::uuid, 'Fix the timeout', 'open')"#,
            &[&pull_request, &server.project],
        )
        .await?;

    let cases = [
        (
            "/telemetry-exception",
            &exception,
            json!({ "occuranceCount": 0, "message": "Timeout after 30 s" }),
            r#"SELECT "occuranceCount"::text || ' ' || "message" FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
            "0 Timeout after 30 s",
        ),
        (
            "/kubernetes-cluster",
            &cluster,
            json!({ "provider": "EKS" }),
            r#"SELECT "provider" FROM "KubernetesCluster" WHERE "_id" = $1::uuid"#,
            "EKS",
        ),
        (
            "/ai-agent-task-pull-request",
            &pull_request,
            json!({ "pullRequestState": "merged" }),
            r#"SELECT "pullRequestState" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1::uuid"#,
            "merged",
        ),
    ];
    for (path, id, data, read, written) in cases {
        let (status, answer) = change(&server, &admin, path, id, data).await?;
        assert_eq!(status, StatusCode::OK, "{path} {answer}");
        let stored: String = sqlx::query_scalar(read)
            .bind(id.as_str())
            .fetch_one(&server.pool)
            .await?;
        assert_eq!(stored, written, "{path}");
    }
    Ok(())
}
