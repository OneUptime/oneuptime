//! A verified domain is verified by its name: renamed, it is one nobody has proved, so it is
//! unverified until its TXT record is found under the new name (`DomainService.onBeforeUpdate`).

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use ou_model_hooks::resource_defaults::DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE;
use serde_json::{json, Value};

/// A domain of the project whose TXT record was found.
async fn verified_domain(server: &Server, name: &str) -> TestResult<String> {
    let id = uuid::Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText", "isVerified") VALUES ($1::uuid, 1, $2::uuid, $3, $1, 'oneuptime-verification-' || $1, true)"#,
            &[&id, &server.project, name],
        )
        .await?;
    Ok(id)
}

async fn stored(server: &Server, id: &str) -> TestResult<(String, bool)> {
    let row =
        sqlx::query_as(r#"SELECT "domain", "isVerified" FROM "Domain" WHERE "_id" = $1::uuid"#)
            .bind(id)
            .fetch_one(&server.pool)
            .await?;
    Ok(row)
}

async fn change(
    server: &Server,
    caller: &Caller,
    id: &str,
    data: Value,
) -> TestResult<(StatusCode, Value)> {
    let path = format!("/domain/{id}");
    server
        .ask(caller, Method::PUT, &path, json!({ "data": data }))
        .await
}

fn refused(message: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "error": message }))
}

#[tokio::test]
async fn a_renamed_domain_is_verified_again_under_its_new_name() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let editors = server
        .team(&[allow("ProjectMember", &[]), allow("EditProjectDomain", &[])])
        .await?;
    let editor = server.member_of(&editors).await?;
    let admin = server.person(true).await?;

    for (caller, who) in [(&owner, "owner"), (&editor, "editor"), (&admin, "admin")] {
        let ours = format!("{who}.acme.io");
        let id = verified_domain(&server, &ours).await?;
        // Saving the name it has, however it is written, changes nothing.
        for same in [
            json!(ours),
            json!(format!(" {}. ", ours.to_uppercase())),
            json!({ "_type": "Domain", "value": ours }),
        ] {
            let (status, answer) = change(&server, caller, &id, json!({ "domain": same })).await?;
            assert_eq!(status, StatusCode::OK, "{who} {answer}");
            assert_eq!(stored(&server, &id).await?, (ours.clone(), true), "{who}");
        }

        let theirs = format!("{who}.globex.io");
        let renamed = json!({ "domain": { "_type": "Domain", "value": theirs } });
        let (status, answer) = change(&server, caller, &id, renamed).await?;
        assert_eq!(status, StatusCode::OK, "{who} {answer}");
        assert_eq!(
            stored(&server, &id).await?,
            (theirs.clone(), false),
            "{who}"
        );

        // Nor does a write of the mark verify it, however it is spelled: its TXT record does,
        // which Verify looks up.
        for data in [
            json!({ "isVerified": true }),
            json!({ "isVerified": "true" }),
            json!({ "isVerified": "1" }),
            json!({ "isVerified": "yes" }),
            json!({ "isVerified": 1 }),
            json!({ "isVerified": true, "domain": ours }),
        ] {
            let answer = change(&server, caller, &id, data).await?;
            assert_eq!(
                answer,
                refused(DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE),
                "{who}"
            );
            assert_eq!(
                stored(&server, &id).await?,
                (theirs.clone(), false),
                "{who}"
            );
        }
    }
    Ok(())
}

/// Whoever may update a domain may take its verification off, and verify a name reserved for
/// tests, which has no TXT record to find, as Node's `DomainService.onBeforeUpdate` let them.
#[tokio::test]
async fn a_domains_mark_is_taken_off_and_a_test_name_verified_by_whoever_may_update_it(
) -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let editors = server
        .team(&[allow("ProjectMember", &[]), allow("EditProjectDomain", &[])])
        .await?;
    let editor = server.member_of(&editors).await?;
    let id = verified_domain(&server, "acme.io").await?;
    let (status, answer) = change(&server, &editor, &id, json!({ "isVerified": false })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(stored(&server, &id).await?, ("acme.io".to_string(), false));

    let test = verified_domain(&server, "status.acme.test").await?;
    let unverified = change(&server, &editor, &test, json!({ "isVerified": false })).await?;
    assert_eq!(unverified.0, StatusCode::OK, "{}", unverified.1);
    let (status, answer) = change(&server, &editor, &test, json!({ "isVerified": true })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let verified = ("status.acme.test".to_string(), true);
    assert_eq!(stored(&server, &test).await?, verified);
    Ok(())
}

#[tokio::test]
async fn a_domain_is_given_a_name_a_domain_can_have() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let id = verified_domain(&server, "acme.io").await?;
    let holds_no_name = "Domain must be a domain name such as example.com, sent as text or as {\"_type\": \"Domain\", \"value\": \"example.com\"}.";
    let long = "a".repeat(90);
    for (sent, message) in [
        (json!(5), holds_no_name.to_string()),
        (json!({ "_type": "Domain" }), holds_no_name.to_string()),
        (
            json!("acme.io/path"),
            "Domain acme.io/path is not in valid format.".to_string(),
        ),
        (
            json!("localhost"),
            "Domain localhost is not in valid format.".to_string(),
        ),
        (
            json!(long),
            format!("Domain {}… is not in valid format.", "a".repeat(80)),
        ),
    ] {
        let renamed = change(&server, &owner, &id, json!({ "domain": sent })).await?;
        assert_eq!(renamed, refused(&message), "{sent}");
        let made = json!({ "data": { "domain": sent } });
        let made = server.ask(&owner, Method::POST, "/domain", made).await?;
        assert_eq!(made, refused(&message), "{sent}");
    }
    assert_eq!(stored(&server, &id).await?, ("acme.io".to_string(), true));
    let domains = r#"SELECT COUNT(*) FROM "Domain" WHERE "projectId" = $1::uuid"#;
    assert_eq!(server.count(domains).await?, 1);

    let path = "/domain";
    let id = server
        .create(&owner, path, json!({ "domain": "Status.Acme.io" }))
        .await?;
    let made = ("status.acme.io".to_string(), false);
    assert_eq!(stored(&server, &id).await?, made);
    Ok(())
}

/// A domain is made unverified: nobody has looked its TXT record up yet, however the mark they
/// send is spelled. What is no mark at all is refused as one.
#[tokio::test]
async fn a_domain_is_not_made_verified() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let verified_later = "Domain cannot be verified during creation. Please verify the domain after creation. Please set isVerified to false.";
    let no_mark = "isVerified must be true or false.";
    for (mark, message) in [
        (json!(true), verified_later),
        (json!("true"), verified_later),
        (json!("1"), verified_later),
        (json!("yes"), verified_later),
        (json!(1), verified_later),
        (json!("maybe"), no_mark),
        (json!({ "_type": "Name", "value": "true" }), no_mark),
    ] {
        let made = json!({ "data": { "domain": "acme.io", "isVerified": mark } });
        let made = server.ask(&owner, Method::POST, "/domain", made).await?;
        assert_eq!(made, refused(message), "{mark}");
    }
    let domains = r#"SELECT COUNT(*) FROM "Domain" WHERE "projectId" = $1::uuid"#;
    assert_eq!(server.count(domains).await?, 0);

    let unverified = json!({ "domain": "acme.io", "isVerified": "no" });
    let id = server.create(&owner, "/domain", unverified).await?;
    assert_eq!(stored(&server, &id).await?, ("acme.io".to_string(), false));
    Ok(())
}
