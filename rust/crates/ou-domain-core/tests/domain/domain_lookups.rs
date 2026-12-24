//! What Verify says of a project's domain: what the lookup of its TXT record found, at DNS
//! servers on this machine.

use crate::dns_server::{dns_server, Says};
use crate::support::*;
use ou_domain_core::{CoreDomainConfig, DomainRecord, LiveDomainVerifier};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

const DOMAIN: &str = "a0000000-0000-4000-8000-000000000001";
const NAME: &str = "acme.io";
const TEXT: &str = "oneuptime-verification-1a2b3c";

/// What Verify answers for a domain that is not verified yet, on a server that asks these DNS
/// servers: the record it looked up. The domain is verified when it was found, and only then.
async fn verified_at(nameservers: Vec<SocketAddr>) -> Res<Value> {
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.domain_verifier = Arc::new(LiveDomainVerifier::with_nameservers(nameservers));
    })?;
    fx.store.insert_domain(DomainRecord {
        id: DOMAIN.to_string(),
        project_id: PROJECT.to_string(),
        domain: NAME.to_string(),
        verification_token: TEXT.to_string(),
        is_verified: false,
    });
    let uri = format!("/api/domain/check-txt/{DOMAIN}");
    let reply = fx.get(&uri).by_owner().send().await?;
    reply.assert_ok();
    let record = reply.json["records"][0].clone();
    let is_found = record["outcome"] == json!("Found");
    assert_eq!(reply.json["isVerified"], json!(is_found), "{record}");
    let saved = fx.store.get_domain(DOMAIN).await?.ok_or("no domain")?;
    assert_eq!(saved.is_verified, is_found, "{record}");
    Ok(record)
}

#[tokio::test]
async fn verify_says_what_the_lookup_found() -> TestResult {
    let another = "v=spf1 -all";
    for (says, outcome, found) in [
        (Says::Code(3), "NameNotFound", json!([])),
        (Says::Txt(vec![]), "NotFound", json!([])),
        (Says::Txt(vec![another]), "WrongValue", json!([another])),
        (
            Says::Txt(vec![another, TEXT]),
            "Found",
            json!([another, TEXT]),
        ),
    ] {
        let server = dns_server(NAME, says).await?;
        assert_eq!(
            verified_at(vec![server]).await?,
            json!({
                "type": "TXT",
                "name": NAME,
                "expectedValue": TEXT,
                "foundValues": found,
                "outcome": outcome,
                "checkedAt": "2026-01-01T00:00:00.000Z",
            })
        );
    }
    Ok(())
}

/// A lookup without an answer is no record that is missing: the next DNS server is asked, and
/// when none answers, Verify says so and with what.
#[tokio::test]
async fn verify_asks_the_next_dns_server_and_says_when_none_answers() -> TestResult {
    let fails = dns_server(NAME, Says::Code(2)).await?;
    let has_it = dns_server(NAME, Says::Txt(vec![TEXT])).await?;
    let found = verified_at(vec![fails, has_it]).await?;
    assert_eq!(found["outcome"], json!("Found"));

    let refuses = dns_server(NAME, Says::Code(5)).await?;
    let failed = verified_at(vec![refuses, fails]).await?;
    assert_eq!(failed["outcome"], json!("LookupFailed"));
    assert_eq!(failed["foundValues"], json!([]));
    assert_eq!(failed["lookupError"], json!("ESERVFAIL"));
    Ok(())
}
