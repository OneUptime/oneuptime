//! What Verify says of a project's domain: what the lookup of its TXT record found, at DNS
//! servers on this machine.

use crate::dns_server::{dns_server, Says};
use crate::support::*;
use async_trait::async_trait;
use axum::http::StatusCode;
use ou_domain_core::{
    CoreDomainConfig, DnsRecordCheck, DomainError, DomainRecord, DomainVerifier,
    InMemoryDomainVerifier, LiveDomainVerifier,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

const DOMAIN: &str = "a0000000-0000-4000-8000-000000000001";
const NAME: &str = "acme.io";
const TEXT: &str = "oneuptime-verification-1a2b3c";

/// The project's domain under this name, with the text its TXT record has to hold.
fn unverified(name: &str) -> DomainRecord {
    DomainRecord {
        id: DOMAIN.to_string(),
        project_id: PROJECT.to_string(),
        domain: name.to_string(),
        verification_token: TEXT.to_string(),
        is_verified: false,
    }
}

/// What Verify answers for a domain that is not verified yet, on a server that asks these DNS
/// servers: the record it looked up. The domain is verified when it was found, and only then.
async fn verified_at(nameservers: Vec<SocketAddr>) -> Res<Value> {
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.domain_verifier = Arc::new(LiveDomainVerifier::with_nameservers(nameservers));
    })?;
    fx.store.insert_domain(unverified(NAME));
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

/// Finds the TXT record of every domain, once the test has let it.
#[derive(Debug, Default)]
struct FoundWhenLet {
    asked: Notify,
    may_answer: Notify,
}

#[async_trait]
impl DomainVerifier for FoundWhenLet {
    async fn check_txt(
        &self,
        domain: &str,
        expected_value: &str,
        now_ms: i64,
    ) -> Result<DnsRecordCheck, DomainError> {
        self.asked.notify_one();
        self.may_answer.notified().await;
        let found = InMemoryDomainVerifier::default();
        found.check_txt(domain, expected_value, now_ms).await
    }
}

/// What Verify answers when `meanwhile` happens while the domain's record is looked up, and the
/// domain as it is saved then.
async fn verified_while(meanwhile: impl FnOnce(&TwinStore)) -> Res<(Reply, Option<DomainRecord>)> {
    let lookup = Arc::new(FoundWhenLet::default());
    let verifier = Arc::clone(&lookup);
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.domain_verifier = verifier;
    })?;
    fx.store.insert_domain(unverified(NAME));
    let uri = format!("/api/domain/check-txt/{DOMAIN}");
    let both = async {
        tokio::join!(fx.get(&uri).by_owner().send(), async {
            lookup.asked.notified().await;
            meanwhile(&fx.store);
            lookup.may_answer.notify_one();
        })
    };
    let (reply, ()) = tokio::time::timeout(Duration::from_secs(60), both).await?;
    Ok((reply?, fx.store.get_domain(DOMAIN).await?))
}

/// A domain is verified by its name: one that a colleague renames while its record is looked up
/// keeps its new name, which nobody has proved.
#[tokio::test]
async fn a_domain_renamed_while_it_is_looked_up_is_not_verified() -> TestResult {
    let renamed = |store: &TwinStore| store.insert_domain(unverified("acme.dev"));
    let (reply, saved) = verified_while(renamed).await?;
    reply.assert_error(
        StatusCode::BAD_REQUEST,
        "This domain was renamed while its TXT record was looked up, so it is not verified. Add the TXT record under its new name, then verify it again.",
    );
    let saved = saved.ok_or("no domain")?;
    assert_eq!(saved.domain, "acme.dev");
    assert!(!saved.is_verified);
    Ok(())
}

#[tokio::test]
async fn a_domain_deleted_while_it_is_looked_up_stays_deleted() -> TestResult {
    let (reply, saved) = verified_while(|store| store.remove_domain(DOMAIN)).await?;
    reply.assert_error(
        StatusCode::BAD_REQUEST,
        "The domain does not exist, or you do not have permission to change it.",
    );
    assert!(saved.is_none());
    Ok(())
}
