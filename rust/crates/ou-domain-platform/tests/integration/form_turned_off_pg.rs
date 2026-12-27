//! A form that takes no more submissions (**Accepting Submissions** is off) keeps the requests it
//! took open to the people who follow them (#20896), by each of the three ways to a form.

use crate::common::{send, TestResult};
use crate::form_people_pg::{Request, Server, ANN};
use crate::form_ways_in::WayIn;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

const NOT_AVAILABLE: &str =
    "This form is not available. It may have been turned off, or the link may be out of date.";
const LEO: &str = "leo@acme.test";

/// Changes columns of the form as its settings do.
async fn change(server: &Server, form: Uuid, set: &str) -> TestResult {
    let sql = format!(r#"UPDATE "Form" SET {set} WHERE "_id" = $1"#);
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(form)
        .execute(&server.project.pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn whoever_follows_a_request_opens_it_when_its_form_takes_no_more() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    for way in [WayIn::Link, WayIn::OwnDomain, WayIn::StatusPage] {
        let request = Request::send(&server, way).await?;
        let form = &request.form;
        server.mailbox.take();
        change(&server, form.id, r#""isEnabled" = FALSE"#).await?;

        let answers = json!({ "title": "Login is down", "email": ANN });
        for refused in [
            form.read(&server.router, way).await?,
            form.submit(&server.router, way, &answers).await?,
        ] {
            assert_eq!(refused.status, StatusCode::NOT_FOUND, "{way:?}");
            assert_eq!(refused.json()?["message"], NOT_AVAILABLE, "{way:?}");
        }

        // The team adds Leo, who is emailed a link: it opens the request.
        let added = request.added_by_team(&json!({ "email": LEO })).await?;
        assert_eq!(added.status, StatusCode::OK, "{way:?}: {}", added.text()?);
        let leo = request.link_of(LEO).await?;
        let emails = server.mailbox.take();
        let to_leo = emails.iter().find(|email| email.to == LEO);
        let to_leo = to_leo.ok_or("Leo was not emailed")?;
        assert!(to_leo.html.contains(&leo), "{way:?}: {}", to_leo.html);
        let opened = request.does(&leo, "follow-up", json!({})).await?;
        assert_eq!(opened["title"], "Checkout is down", "{way:?}");
        assert_eq!(opened["state"]["name"], "New", "{way:?}");
        assert_eq!(opened["formName"], "Report a problem", "{way:?}");

        // He answers, adds somebody and stops following it.
        let message = json!({ "answers": { "message": "It is back" } });
        let answered = request.does(&leo, "follow-up/reply", message).await?;
        assert_eq!(answered["messages"][0]["text"], "It is back", "{way:?}");
        let mia = json!({ "email": "mia@acme.test" });
        let people = request.does(&leo, "follow-up/people", mia).await?;
        assert_eq!(people["people"].as_array().map(Vec::len), Some(3));
        request.does(&leo, "follow-up/stop", json!({})).await?;
        let gone = request.visitor(&leo, "follow-up", json!({})).await?;
        assert_eq!(gone.status, StatusCode::NOT_FOUND, "{way:?}");

        // What protects the form protects the request too.
        change(&server, form.id, r#""ipWhitelist" = '203.0.113.0/24'"#).await?;
        let elsewhere = request
            .visitor(&request.ann, "follow-up", json!({}))
            .await?;
        assert_eq!(elsewhere.status, StatusCode::FORBIDDEN, "{way:?}");
        change(&server, form.id, r#""ipWhitelist" = NULL"#).await?;
        request.does(&request.ann, "follow-up", json!({})).await?;

        // Without follow-ups, nothing of it opens.
        change(&server, form.id, r#""enableFollowUps" = FALSE"#).await?;
        for route in ["", "/reply", "/people", "/stop"] {
            let route = format!("follow-up{route}");
            let closed = request.visitor(&request.ann, &route, json!({})).await?;
            assert_eq!(closed.status, StatusCode::NOT_FOUND, "{way:?}, {route}");
            assert_eq!(closed.json()?["message"], NOT_AVAILABLE, "{way:?}, {route}");
        }
    }
    Ok(())
}

/// The form's page asks for its sign-in first, and learns there whether there is a form to show.
#[tokio::test]
async fn a_forms_page_is_told_whether_it_takes_submissions() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let request = Request::send(&server, WayIn::Link).await?;
    let form = &request.form;
    let path = format!("/api/form/public/{}/sign-in-state", form.share_key);
    let headers = [("origin", "https://oneuptime.com")];
    let told = async || -> TestResult<(StatusCode, Value)> {
        let answer = send(&server.router, Method::GET, &path, &headers, None).await?;
        Ok((answer.status, answer.json()?))
    };
    let mut expected = json!({
        "requireSignIn": false, "isSignedIn": false, "isAcceptingSubmissions": true
    });
    assert_eq!(told().await?, (StatusCode::OK, expected.clone()));
    change(&server, form.id, r#""isEnabled" = FALSE"#).await?;
    expected["isAcceptingSubmissions"] = json!(false);
    assert_eq!(told().await?, (StatusCode::OK, expected));
    change(&server, form.id, r#""enableFollowUps" = FALSE"#).await?;
    assert_eq!(told().await?.0, StatusCode::NOT_FOUND);
    Ok(())
}
