//! Sign-in secrets (`User.password`, `UserTotpAuth.twoFactorOtpUrl`, `UserTotpAuth.twoFactorSecret`)
//! must never leave the server via CRUD selects, filters, counts, or sorts for any API caller
//! (own session, master admin session, or Master API Key).

use crate::server::{Caller, Server, TestResult, SECRET};
use http::{Method, StatusCode};
use ou_db_pg::{find_table, InteractionProps, UpdateBy};
use serde_json::{json, Value};
use uuid::Uuid;

async fn setup_master_key(server: &Server, admin_id: &str) -> TestResult<Caller> {
    let raw_key = Uuid::new_v4().to_string();
    server
        .run(
            r#"UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = true,
                   "masterApiKey" = encode(sha256(convert_to($1 || $2, 'UTF8')), 'hex')"#,
            &[SECRET, &raw_key],
        )
        .await?;
    Ok(Caller::with_key(admin_id, &raw_key))
}

/// What the app's own page and the list of apps answer `caller`, who asks for the setup address of
/// `app` and says that `column` is to be `left_out`.
async fn ask_for_address_without(
    server: &Server,
    caller: &Caller,
    app: &str,
    column: &str,
    left_out: &Value,
) -> TestResult<[Value; 2]> {
    let select = json!({ "_id": true, "twoFactorOtpUrl": true, column: left_out });
    let item_path = format!("/user-totp-auth/{app}/get-item");
    let item = json!({ "select": select });
    let (item_status, item) = server.ask(caller, Method::POST, &item_path, item).await?;
    assert_eq!(item_status, StatusCode::OK, "{item}");
    let list = json!({ "select": select, "query": { "_id": app } });
    let (list_status, list) = server
        .ask(caller, Method::POST, "/user-totp-auth/get-list", list)
        .await?;
    assert_eq!(list_status, StatusCode::OK, "{list}");
    let rows = [item, list["data"][0].clone()];
    for row in &rows {
        assert_eq!(row["_id"], json!(app), "{row}");
        assert_eq!(row.get(column), None, "left out: {row}");
    }
    Ok(rows)
}

#[tokio::test]
async fn password_hashes_and_totp_setup_uris_cannot_be_read_or_filtered_over_the_api() -> TestResult
{
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let person = server.person(false).await?;
    let admin = server.person(true).await?;
    let master_key = setup_master_key(&server, &admin.id).await?;

    // Seed a stored scrypt-shaped password hash and salt on the user row.
    server
        .run(
            r#"UPDATE "User" SET "password" = 'scrypt$N=16384$r=8$p=1$salt$hashvalue',
                   "passwordSalt" = 'per-user-salt',
                   "resetPasswordToken" = 'reset-tok-hash',
                   "magicLinkToken" = 'magic-tok-hash'
               WHERE "_id" = $1::uuid"#,
            &[&person.id],
        )
        .await?;

    // Confirm person's session so they can create an authenticator app.
    server.confirms(&person).await?;
    let (create_status, created) = server
        .ask(
            &person,
            Method::POST,
            "/user-totp-auth",
            json!({ "data": { "name": "Phone App" } }),
        )
        .await?;
    assert_eq!(create_status, StatusCode::OK, "{created}");
    let totp_id = created["_id"].as_str().ok_or("no totp id")?;
    let created_url = created["twoFactorOtpUrl"]
        .as_str()
        .ok_or("create should return setup uri")?;
    assert!(created_url.starts_with("otpauth://totp/"), "{created_url}");

    // While unverified, the owner can fetch twoFactorOtpUrl to complete setup; admin & master key cannot.
    let (status, own_unverified) = server
        .ask(
            &person,
            Method::POST,
            &format!("/user-totp-auth/{totp_id}/get-item"),
            json!({ "select": { "_id": true, "twoFactorOtpUrl": true } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{own_unverified}");
    assert_eq!(own_unverified["twoFactorOtpUrl"], json!(created_url));

    for (who, caller) in [("admin", &admin), ("master_key", &master_key)] {
        let (status, answer) = server
            .ask(
                caller,
                Method::POST,
                &format!("/user-totp-auth/{totp_id}/get-item"),
                json!({ "select": { "_id": true, "twoFactorOtpUrl": true } }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{who}: {answer}");
        assert!(
            answer.get("twoFactorOtpUrl").is_none(),
            "{who} must not receive unverified twoFactorOtpUrl: {answer}"
        );
    }

    let stored_address: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "_id" = $1::uuid"#,
    )
    .bind(totp_id)
    .fetch_one(&server.pool)
    .await?;

    // Confirm the authenticator via root update (mirrors verification flow) and verify DB cleared it.
    let totp_table = find_table("UserTotpAuth").ok_or("UserTotpAuth")?;
    let update = UpdateBy::by_id(
        Uuid::parse_str(totp_id)?,
        json!({ "isVerified": true })
            .as_object()
            .cloned()
            .ok_or("obj")?,
        InteractionProps::root(),
    );
    server.service().update_by(totp_table, update).await?;
    let stored_url: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "_id" = $1::uuid"#,
    )
    .bind(totp_id)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(stored_url, "");

    // Now test all three callers: own session, server admin, and Master API Key.
    let callers: [(&str, &Caller); 3] = [
        ("person", &person),
        ("admin", &admin),
        ("master_key", &master_key),
    ];

    // A row that still holds an address, as a server of an older release leaves it, shows it while
    // the app is not confirmed and to its owner alone, also when the request leaves out whose the
    // app is or whether it is confirmed.
    for is_confirmed in [true, false] {
        server
            .run(
                r#"UPDATE "UserTotpAuth" SET "twoFactorOtpUrl" = $1, "isVerified" = $2::boolean
                   WHERE "_id" = $3::uuid"#,
                &[&stored_address, &is_confirmed.to_string(), totp_id],
            )
            .await?;
        for (who, caller) in callers {
            let shown = (!is_confirmed && who == "person").then(|| json!(created_url));
            for column in ["isVerified", "userId"] {
                for left_out in [json!(false), Value::Null] {
                    for row in
                        ask_for_address_without(&server, caller, totp_id, column, &left_out).await?
                    {
                        assert_eq!(
                            row.get("twoFactorOtpUrl"),
                            shown.as_ref(),
                            "{who}, confirmed: {is_confirmed}, {column}: {left_out}"
                        );
                    }
                }
            }
        }
    }

    for (who, caller) in callers {
        // Selecting User.password (and sibling secrets) via get-item and get-list is refused with 422.
        for col in [
            "password",
            "passwordSalt",
            "resetPasswordToken",
            "magicLinkToken",
        ] {
            let body = json!({ "select": { col: true } });
            let (s_item, a_item) = server
                .ask(
                    caller,
                    Method::POST,
                    &format!("/user/{}/get-item", person.id),
                    body.clone(),
                )
                .await?;
            assert_eq!(
                s_item,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{who} get-item User.{col}: {a_item}"
            );
            let (s_list, a_list) = server
                .ask(caller, Method::POST, "/user/get-list", body)
                .await?;
            assert_eq!(
                s_list,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{who} get-list User.{col}: {a_list}"
            );
        }

        // Filtering or sorting on User.password is refused with 422.
        for (path, body) in [
            (
                "/user/get-list",
                json!({ "query": { "password": { "_type": "Search", "value": "scrypt" } } }),
            ),
            (
                "/user/count",
                json!({ "query": { "password": { "_type": "Search", "value": "scrypt" } } }),
            ),
            ("/user/get-list", json!({ "sort": { "password": "ASC" } })),
        ] {
            let (status, answer) = server.ask(caller, Method::POST, path, body).await?;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{who} {path}: {answer}"
            );
        }

        // Filtering or sorting on UserTotpAuth.twoFactorOtpUrl / twoFactorSecret is refused with 422.
        for col in ["twoFactorOtpUrl", "twoFactorSecret"] {
            let cases: [(&str, Value); 5] = [
                (
                    "/user-totp-auth/get-list",
                    json!({ "query": { col: { "_type": "Search", "value": "otpauth" } } }),
                ),
                (
                    "/user-totp-auth/count",
                    json!({ "query": { col: { "_type": "Search", "value": "otpauth" } } }),
                ),
                (
                    "/user-totp-auth/get-list",
                    json!({
                        "query": {
                            "_f": {
                                "_type": "FilterGroups",
                                "match": "AnyOf",
                                "groups": [{ col: { "_type": "Search", "value": "secret=" } }]
                            }
                        }
                    }),
                ),
                (
                    "/user-totp-auth/get-list",
                    json!({
                        "query": {
                            "_m": {
                                "_type": "MultiSearch",
                                "value": "secret=",
                                "fields": [col]
                            }
                        }
                    }),
                ),
                (
                    "/user-totp-auth/get-list",
                    json!({ "sort": { col: "ASC" } }),
                ),
            ];
            for (path, body) in cases {
                let (status, answer) = server.ask(caller, Method::POST, path, body).await?;
                assert_eq!(
                    status,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{who} {path} ({col}): {answer}"
                );
            }
        }
    }

    Ok(())
}
