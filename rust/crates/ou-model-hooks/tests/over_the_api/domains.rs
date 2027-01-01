//! A domain is verified by its TXT record, which an update that marks it as verified looks up. A
//! verified one is verified by its name: renamed, it is one nobody has proved, so it is
//! unverified until its TXT record is found under the new name (`DomainService.onBeforeUpdate`).

use crate::server::{allow, Caller, Server, TestResult};
use async_trait::async_trait;
use http::{Method, StatusCode};
use ou_db_pg::{find_table, DbError, InteractionProps, UpdateBy};
use ou_model_hooks::resource_defaults::DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE;
use ou_model_hooks::{DomainTxtRecord, DomainTxtRecords};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// DNS as a test sets it.
#[derive(Debug, Default)]
struct Dns {
    /// What the lookup of a domain's TXT record finds: that it is missing, for one not set.
    finds: Mutex<HashMap<String, DomainTxtRecord>>,
    /// The domain and the text of each lookup.
    looked_up: Mutex<Vec<(String, String)>>,
}

impl Dns {
    fn finds(&self, domain: &str, record: DomainTxtRecord) {
        self.finds.lock().insert(domain.to_string(), record);
    }

    /// What was looked up since this was last asked.
    fn looked_up(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.looked_up.lock())
    }
}

#[async_trait]
impl DomainTxtRecords for Dns {
    async fn look_up(&self, domain: &str, text: &str) -> DomainTxtRecord {
        let asked = (domain.to_string(), text.to_string());
        self.looked_up.lock().push(asked);
        let found = self.finds.lock().get(domain).cloned();
        found.unwrap_or(DomainTxtRecord::Missing)
    }
}

/// A server that looks TXT records up at `dns`.
async fn server_at(dns: &Arc<Dns>) -> TestResult<Option<Server>> {
    let records: Arc<dyn DomainTxtRecords> = dns.clone();
    Server::start_with(|deps| deps.with_domain_txt_records(records)).await
}

/// The text of the TXT record that verifies the domain `id`.
fn text_of(id: &str) -> String {
    format!("oneuptime-verification-{id}")
}

/// What an update is told that marks a domain without its TXT record as verified.
fn no_record(id: &str, domain: &str) -> String {
    let text = text_of(id);
    format!("Verification TXT record {text} not found in domain {domain}. Please add a TXT record to verify the domain. If you have already added the TXT record, please wait for few hours to let DNS to propagate.")
}

/// A domain of the project.
async fn domain(server: &Server, name: &str, is_verified: bool) -> TestResult<String> {
    let id = uuid::Uuid::new_v4().to_string();
    server
        .run(
            r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText", "isVerified") VALUES ($1::uuid, 1, $2::uuid, $3, $1, $4, $5::boolean)"#,
            &[&id, &server.project, name, &text_of(&id), &is_verified.to_string()],
        )
        .await?;
    Ok(id)
}

/// A domain of the project whose TXT record was found.
async fn verified_domain(server: &Server, name: &str) -> TestResult<String> {
    domain(server, name, true).await
}

/// An API key of the project that may change its domains, as Terraform signs in with.
async fn api_key(server: &Server, owner: &Caller) -> TestResult<Caller> {
    let data = json!({ "name": "Terraform", "expiresAt": "2100-01-01T00:00:00Z" });
    let (status, made) = server
        .ask(owner, Method::POST, "/api-key", json!({ "data": data }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{made}");
    let id = made["_id"].as_str().ok_or("no id")?;
    // Whoever changes a record has to be able to read it.
    for permission in ["ReadProjectDomain", "EditProjectDomain"] {
        let may = json!({ "apiKeyId": id, "permission": permission });
        server.create(owner, "/api-key-permission", may).await?;
    }
    let key = made["apiKey"]["value"].as_str().ok_or("no key")?;
    Ok(Caller::with_key(id, key))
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
async fn an_update_verifies_a_domain_once_its_txt_record_is_there() -> TestResult {
    let dns = Arc::new(Dns::default());
    let Some(server) = server_at(&dns).await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let editors = server
        .team(&[allow("ProjectMember", &[]), allow("EditProjectDomain", &[])])
        .await?;
    let editor = server.member_of(&editors).await?;
    let admin = server.person(true).await?;
    let key = api_key(&server, &owner).await?;

    let mark = json!({ "isVerified": true });
    for (caller, who) in [
        (&owner, "owner"),
        (&editor, "editor"),
        (&admin, "admin"),
        (&key, "key"),
    ] {
        let name = format!("{who}.acme.io");
        let id = domain(&server, &name, false).await?;
        let its_record = [(name.clone(), text_of(&id))];
        let answer = change(&server, caller, &id, mark.clone()).await?;
        assert_eq!(answer, refused(&no_record(&id, &name)), "{who}");
        assert_eq!(dns.looked_up(), its_record, "{who}");
        assert_eq!(stored(&server, &id).await?, (name.clone(), false), "{who}");

        // No answer is not a record that is missing.
        let no_answer = format!("We could not look up the TXT record of {name}.");
        dns.finds(&name, DomainTxtRecord::Unread(no_answer.clone()));
        let answer = change(&server, caller, &id, mark.clone()).await?;
        assert_eq!(answer, refused(&no_answer), "{who}");
        assert_eq!(stored(&server, &id).await?, (name.clone(), false), "{who}");

        // Sent with the name it has, as by Terraform, it is no rename.
        dns.finds(&name, DomainTxtRecord::Found);
        let named = json!({ "_type": "Domain", "value": name });
        let whole = json!({ "domain": named, "isVerified": true });
        let (status, answer) = change(&server, caller, &id, whole).await?;
        assert_eq!(status, StatusCode::OK, "{who} {answer}");
        assert_eq!(stored(&server, &id).await?, (name.clone(), true), "{who}");
        dns.looked_up();

        // It is verified: marked once more, it stays so, and nothing is looked up.
        dns.finds(&name, DomainTxtRecord::Missing);
        let (status, answer) = change(&server, caller, &id, mark.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{who} {answer}");
        assert_eq!(stored(&server, &id).await?, (name, true), "{who}");
        assert!(dns.looked_up().is_empty(), "{who}");
    }

    // Nothing is looked up for somebody who may not change the project's domains.
    let readers = server.team(&[allow("ReadProjectDomain", &[])]).await?;
    let reader = server.member_of(&readers).await?;
    let id = domain(&server, "reader.acme.io", false).await?;
    let (status, answer) = change(&server, &reader, &id, mark).await?;
    assert_ne!(status, StatusCode::OK, "{answer}");
    assert!(dns.looked_up().is_empty());
    assert!(!stored(&server, &id).await?.1);
    Ok(())
}

/// An update of several domains verifies all of them or none, so none is verified that nobody
/// proved.
#[tokio::test]
async fn one_missing_record_refuses_an_update_of_several_domains() -> TestResult {
    let dns = Arc::new(Dns::default());
    let Some(server) = server_at(&dns).await? else {
        return Ok(());
    };
    let table = find_table("Domain").ok_or("no table Domain")?;
    let mut admin =
        InteractionProps::for_user(server.person(true).await?.id, Some(server.project.as_str()));
    admin.is_master_admin = true;
    let names = ["one.acme.io", "status.acme.test", "two.acme.io"];
    let mut ids = Vec::new();
    for name in names {
        ids.push(domain(&server, name, false).await?);
    }
    let mark = |query: Value, props: &InteractionProps| -> TestResult<UpdateBy> {
        let query = query.as_object().cloned().ok_or("no query")?;
        let data = Map::from_iter([("isVerified".to_string(), Value::Bool(true))]);
        Ok(UpdateBy::new(query, data, props.clone()))
    };
    let all = json!({ "projectId": server.project });
    let service = server.service();

    dns.finds("one.acme.io", DomainTxtRecord::Found);
    let refused = service.update_by(table, mark(all.clone(), &admin)?).await;
    let two = no_record(&ids[2], "two.acme.io");
    assert_eq!(refused.err(), Some(DbError::BadData(two)));
    for (id, name) in ids.iter().zip(names) {
        assert_eq!(stored(&server, id).await?, (name.to_string(), false));
    }

    dns.looked_up();
    dns.finds("two.acme.io", DomainTxtRecord::Found);
    assert_eq!(service.update_by(table, mark(all, &admin)?).await?, 3);
    for (id, name) in ids.iter().zip(names) {
        assert_eq!(stored(&server, id).await?, (name.to_string(), true));
    }
    let mut looked_up = dns.looked_up();
    looked_up.sort();
    let one = ("one.acme.io".to_string(), text_of(&ids[0]));
    let two = ("two.acme.io".to_string(), text_of(&ids[2]));
    assert_eq!(looked_up, [one, two]);

    // A domain is verified in a project, and by the text stored for it. OneUptime itself marks
    // one without a lookup.
    let bare = domain(&server, "bare.acme.io", false).await?;
    let empty = r#"UPDATE "Domain" SET "domainVerificationText" = '' WHERE "_id" = $1::uuid"#;
    server.run(empty, &[&bare]).await?;
    let its_id = json!({ "_id": bare });
    let no_text = format!("Domain verification text with id {bare} not found.");
    let refused = service
        .update_by(table, mark(its_id.clone(), &admin)?)
        .await;
    assert_eq!(refused.err(), Some(DbError::BadData(no_text)));
    admin.tenant_id = None;
    let refused = service
        .update_by(table, mark(its_id.clone(), &admin)?)
        .await;
    let no_project = "Project ID is required to verify the domain.".to_string();
    assert_eq!(refused.err(), Some(DbError::BadData(no_project)));
    let root = InteractionProps::root();
    assert_eq!(service.update_by(table, mark(its_id, &root)?).await?, 1);
    assert!(stored(&server, &bare).await?.1);
    assert!(dns.looked_up().is_empty());
    Ok(())
}

/// Renames the domain while its record is looked up, which it finds.
#[derive(Debug, Default)]
struct RenamedMeanwhile {
    pool: OnceLock<PgPool>,
}

#[async_trait]
impl DomainTxtRecords for RenamedMeanwhile {
    async fn look_up(&self, domain: &str, _text: &str) -> DomainTxtRecord {
        let Some(pool) = self.pool.get() else {
            return DomainTxtRecord::Missing;
        };
        let rename = r#"UPDATE "Domain" SET "domain" = 'globex.io', "isVerified" = false WHERE "domain" = $1"#;
        match sqlx::query(rename).bind(domain).execute(pool).await {
            Ok(_) => DomainTxtRecord::Found,
            Err(err) => DomainTxtRecord::Unread(err.to_string()),
        }
    }
}

#[tokio::test]
async fn a_domain_renamed_while_its_record_is_looked_up_is_not_verified() -> TestResult {
    let records = Arc::new(RenamedMeanwhile::default());
    let hooks: Arc<dyn DomainTxtRecords> = records.clone();
    let started = Server::start_with(|deps| deps.with_domain_txt_records(hooks)).await?;
    let Some(server) = started else {
        return Ok(());
    };
    records.pool.get_or_init(|| server.pool.clone());
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let id = domain(&server, "acme.io", false).await?;
    let (status, answer) = change(&server, &owner, &id, json!({ "isVerified": true })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let unproved = ("globex.io".to_string(), false);
    assert_eq!(stored(&server, &id).await?, unproved);
    Ok(())
}

#[tokio::test]
async fn a_renamed_domain_is_verified_again_under_its_new_name() -> TestResult {
    let dns = Arc::new(Dns::default());
    let Some(server) = server_at(&dns).await? else {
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
        // under the name it has now.
        dns.finds(&ours, DomainTxtRecord::Found);
        for mark in [
            json!(true),
            json!("true"),
            json!("1"),
            json!("yes"),
            json!(1),
        ] {
            let answer = change(&server, caller, &id, json!({ "isVerified": mark })).await?;
            assert_eq!(answer, refused(&no_record(&id, &theirs)), "{who}");
            assert_eq!(
                stored(&server, &id).await?,
                (theirs.clone(), false),
                "{who}"
            );
        }

        // A rename takes the verification away also where the same write sets the mark.
        dns.looked_up();
        let both = json!({ "isVerified": true, "domain": ours });
        let (status, answer) = change(&server, caller, &id, both).await?;
        assert_eq!(status, StatusCode::OK, "{who} {answer}");
        assert_eq!(stored(&server, &id).await?, (ours, false), "{who}");
        assert!(dns.looked_up().is_empty(), "{who}");
    }
    Ok(())
}

/// Commits `first` once somebody waits for the row it holds.
async fn commit_once_waited_for(pool: &PgPool, first: Transaction<'_, Postgres>) -> TestResult {
    let is_waited_for = r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
         WHERE "datname" = current_database() AND "wait_event_type" = 'Lock')"#;
    for _ in 0..250 {
        if sqlx::query_scalar(is_waited_for).fetch_one(pool).await? {
            return Ok(first.commit().await?);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err("nobody waited for the row".into())
}

/// Saving the name a domain has leaves its verification. One that the domain was given under
/// another name, after the save had read it and before it is written, is not this name's.
#[tokio::test]
async fn a_saved_name_does_not_keep_the_verification_of_another_one() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let id = domain(&server, "globex.io", false).await?;
    let mut meanwhile = server.pool.begin().await?;
    sqlx::query(
        r#"UPDATE "Domain" SET "domain" = 'acme.io', "isVerified" = true WHERE "_id" = $1::uuid"#,
    )
    .bind(&id)
    .execute(&mut *meanwhile)
    .await?;
    let (saved, verified) = tokio::join!(
        change(&server, &owner, &id, json!({ "domain": "globex.io" })),
        commit_once_waited_for(&server.pool, meanwhile),
    );
    verified?;
    let (status, answer) = saved?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let unproved = ("globex.io".to_string(), false);
    assert_eq!(stored(&server, &id).await?, unproved);
    Ok(())
}

/// A name kept from before names were cleaned is the same one once it is: the domain stays
/// verified. A save that takes the verification off as well takes it off.
#[tokio::test]
async fn a_name_stored_in_capitals_is_cleaned_and_stays_verified() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    for written in ["Status.ACME.io", "status.acme.io.", " status.acme.io "] {
        let id = verified_domain(&server, written).await?;
        for (data, is_verified) in [
            (json!({ "domain": "status.acme.io" }), true),
            (
                json!({ "domain": "status.acme.io", "isVerified": false }),
                false,
            ),
        ] {
            let (status, answer) = change(&server, &owner, &id, data).await?;
            assert_eq!(status, StatusCode::OK, "{written:?} {answer}");
            let cleaned = ("status.acme.io".to_string(), is_verified);
            assert_eq!(stored(&server, &id).await?, cleaned, "{written:?}");
        }
        let delete = r#"DELETE FROM "Domain" WHERE "_id" = $1::uuid"#;
        server.run(delete, &[&id]).await?;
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
    // This server looks no TXT record up.
    let answer = change(&server, &editor, &id, json!({ "isVerified": true })).await?;
    let by_verify = refused(DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE);
    assert_eq!(answer, by_verify);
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
