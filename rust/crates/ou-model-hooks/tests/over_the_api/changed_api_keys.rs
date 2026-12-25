//! What an API key may do ends with the request that takes it away, on the server that took it,
//! also while Valkey is away and after it is back (#17335).

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

/// A key of the project that reads its labels, and the row that lets it.
struct Key {
    id: String,
    caller: Caller,
    permission: String,
}

async fn key(server: &Server, owner: &Caller, name: &str) -> TestResult<Key> {
    let data = json!({ "name": name, "expiresAt": "2100-01-01T00:00:00Z" });
    let (status, made) = server
        .ask(owner, Method::POST, "/api-key", json!({ "data": data }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{made}");
    let id = made["_id"].as_str().ok_or("no id")?.to_string();
    let caller = Caller::with_key(&id, made["apiKey"]["value"].as_str().ok_or("no key")?);
    let reads = json!({ "apiKeyId": id, "permission": "ReadProjectLabel" });
    let permission = server.create(owner, "/api-key-permission", reads).await?;
    Ok(Key {
        id,
        caller,
        permission,
    })
}

/// What the key is answered when it reads the project's labels.
async fn reads_labels(server: &Server, caller: &Caller) -> TestResult<(StatusCode, Value)> {
    server
        .ask(caller, Method::POST, "/label/get-list", json!({}))
        .await
}

#[tokio::test]
async fn a_key_taken_away_while_valkey_is_away_is_refused_at_once() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let deleted = key(&server, &owner, "Deleted").await?;
    let expired = key(&server, &owner, "Expired").await?;
    let lessened = key(&server, &owner, "Lessened").await?;
    let unknown = Caller::with_key("unknown", &Uuid::new_v4().to_string());
    let (_, refused_as_unknown) = reads_labels(&server, &unknown).await?;

    // Each is kept by the server as it was found, with Valkey there and then away.
    for is_away in [false, true] {
        server.valkey.set_away(is_away);
        for one in [&deleted, &expired, &lessened] {
            let (status, answer) = reads_labels(&server, &one.caller).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
    }

    let past = json!({ "data": { "expiresAt": "2020-01-01T00:00:00Z" } });
    let taken = format!("/api-key-permission/{}", lessened.permission);
    for (method, path, body) in [
        (
            Method::DELETE,
            format!("/api-key/{}", deleted.id),
            json!({}),
        ),
        (Method::PUT, format!("/api-key/{}", expired.id), past),
        (Method::DELETE, taken, json!({})),
    ] {
        let (status, answer) = server.ask(&owner, method, &path, body).await?;
        assert_eq!(status, StatusCode::OK, "{path} {answer}");
    }
    for is_away in [true, false] {
        server.valkey.set_away(is_away);
        for one in [&deleted, &expired] {
            let (status, answer) = reads_labels(&server, &one.caller).await?;
            assert_ne!(status, StatusCode::OK, "away: {is_away}");
            assert_eq!(answer, refused_as_unknown, "away: {is_away}");
        }
        let (status, answer) = reads_labels(&server, &lessened.caller).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    }
    Ok(())
}
