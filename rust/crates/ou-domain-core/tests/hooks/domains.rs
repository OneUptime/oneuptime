//! Verify, on a project's domain (`GET /domain/check-txt/:id`): the domain it marks as verified is
//! in the project's audit log.

use crate::api::{id_of, ok, Api, Res};
use axum::http::Method;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

/// The entry names the person, or the API key, who had the TXT record looked up, and holds the
/// mark alone. A domain that is verified already is not verified again.
#[tokio::test]
async fn a_verified_domain_is_in_the_audit_log_with_who_verified_it() -> Res<()> {
    let api = or_skip!(Api::start(|_| Ok(())).await?).with_domain_routes();
    let owner: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "name" = 'Owner'"#)
        .fetch_one(&api.pool)
        .await?;
    let owner = owner.to_string();
    let key = api.api_key(&["EditProjectDomain", "ReadProjectDomain"]);

    let mut told = Vec::new();
    for (name, is_api_key) in [("acme.io", false), ("acme.dev", true)] {
        let id = id_of(&ok(api.create("domain", json!({ "domain": name })).await?));
        let uri = format!("/api/domain/check-txt/{id}");
        for _ in 0..2 {
            let answer = if is_api_key {
                api.get_with_api_key(key, &uri).await?
            } else {
                api.ask(Method::GET, &uri, None).await?
            };
            assert_eq!(ok(answer)["isVerified"], json!(true), "{name}");
        }
        let saved = api.saved("Domain", &id).await?;
        assert_eq!(saved["isVerified"], json!(true), "{name}");
        told.push(id);
    }

    let entries = api.audit.updates();
    let who: Vec<_> = entries
        .iter()
        .map(|entry| {
            let event = &entry.event;
            let (person, key) = (event.user_id.as_deref(), event.api_key_name.as_deref());
            (
                event.table_name.as_str(),
                event.record_id.as_str(),
                person,
                key,
            )
        })
        .collect();
    assert_eq!(
        who,
        [
            ("Domain", told[0].as_str(), Some(owner.as_str()), None),
            ("Domain", told[1].as_str(), None, Some("Deploy pipeline")),
        ]
    );
    for entry in &entries {
        assert_eq!(entry.before.get("isVerified"), Some(&json!(false)));
        assert_eq!(entry.after.get("isVerified"), Some(&Value::Bool(true)));
        assert!(!entry.after.contains_key("domain"), "{:?}", entry.after);
    }
    Ok(())
}
