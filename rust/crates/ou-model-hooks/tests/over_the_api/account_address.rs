//! The email address of an account: nobody signs in again to an account that has none.

use crate::server::{Server, TestResult};
use http::{Method, StatusCode};
use ou_testkit::or_skip;
use serde_json::{json, Value};

#[tokio::test]
async fn an_address_that_is_none_leaves_the_account_as_it_was() -> TestResult {
    let server = or_skip!(Server::start().await?);
    let person = server.person(false).await?;
    let admin = server.person(true).await?;
    let typed = |address: &str| json!({ "_type": "Email", "value": address });
    let refusals = [
        (json!(""), "Email  is not in valid format."),
        (typed(""), "Email  is not in valid format."),
        (Value::Null, "Email  is not in valid format."),
        (json!("nope"), "Email nope is not in valid format."),
        (typed("nope"), "Email nope is not in valid format."),
    ];
    for caller in [&person, &admin] {
        server.confirms(caller).await?;
        for (address, words) in &refusals {
            let body = json!({ "data": { "email": address } });
            let path = format!("/user/{}", person.id);
            let answer = server.ask(caller, Method::PUT, &path, body).await?;
            let refused = (StatusCode::BAD_REQUEST, json!({ "error": words }));
            assert_eq!(answer, refused, "{address}");
        }
    }
    let kept: (String, Option<String>) = sqlx::query_as(
        r#"SELECT "email", "newUnverifiedTemporaryEmail" FROM "User" WHERE "_id" = $1::uuid"#,
    )
    .bind(&person.id)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(kept, (format!("{}@example.com", person.id), None));
    Ok(())
}
