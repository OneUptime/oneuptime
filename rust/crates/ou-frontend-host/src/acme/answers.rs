//! What an ACME server answers (RFC 8555 7.1 and 8).
//!
//! It says more than this client uses, and may say what no RFC names yet: ways to prove a name
//! with fields of their own, statuses, problems of another shape. None of that may cost an order.
//! So an entry of a list that cannot be read is passed over, and what an answer may go without is
//! taken as not there when it cannot be read (RFC 9457 3.1). What an order cannot do without (where
//! it goes on, its status) is required.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AcmeDirectory {
    pub(super) new_nonce: String,
    pub(super) new_account: String,
    pub(super) new_order: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct AcmeOrderResponse {
    pub(super) status: String,
    #[serde(default)]
    pub(super) authorizations: Vec<String>,
    pub(super) finalize: String,
    #[serde(default)]
    pub(super) certificate: Option<String>,
    #[serde(default, deserialize_with = "if_readable")]
    pub(super) error: Option<AcmeProblemDetails>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AcmeAuthorizationResponse {
    pub(super) status: String,
    /// Those with a token, as HTTP-01 and DNS-01 are. A server offers every way it knows, and
    /// DNS-PERSIST-01, whose TXT record stays, has none.
    #[serde(default, deserialize_with = "readable_entries")]
    pub(super) challenges: Vec<AcmeChallengeObject>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AcmeChallengeObject {
    #[serde(rename = "type")]
    pub(super) challenge_type: String,
    pub(super) url: String,
    pub(super) token: String,
    #[serde(default, deserialize_with = "if_readable")]
    pub(super) error: Option<AcmeProblemDetails>,
}

/// What an ACME server says is wrong (RFC 8555 6.7): with a request it refuses, or with a
/// challenge or an order that failed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AcmeProblemDetails {
    /// RFC 8555 error URN (e.g. `"urn:ietf:params:acme:error:caa"`).
    #[serde(rename = "type", deserialize_with = "if_readable")]
    pub problem_type: String,
    /// Human-readable CA error detail.
    #[serde(deserialize_with = "if_readable")]
    pub detail: String,
    /// The problems of single names, where the CA tells them apart.
    #[serde(deserialize_with = "readable_entries")]
    pub subproblems: Vec<AcmeProblemDetails>,
}

fn if_readable<'de, D, T>(member: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(serde_json::from_value(Value::deserialize(member)?).unwrap_or_default())
}

fn readable_entries<'de, D, T>(list: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let entries: Vec<Value> = if_readable(list)?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An authorization as Let's Encrypt and Google Trust Services write one, with every way to
    /// prove the name, and with what a server may offer one day.
    #[test]
    fn an_authorization_is_read_by_the_challenges_with_a_token() -> TestResult {
        let http_01 = json!({
            "type": "http-01",
            "url": "https://ca.example/challenge/1",
            "status": "pending",
            "token": "token-1",
        });
        let others = [
            json!({
                "type": "dns-persist-01",
                "url": "https://ca.example/challenge/2",
                "status": "pending",
                "accounturi": "https://ca.example/account/1",
                "issuer-domain-names": ["ca.example"],
            }),
            json!({ "type": "email-reply-00", "url": "https://ca.example/challenge/3", "token": null }),
            json!({ "type": "of-tomorrow", "token": { "parts": [1, 2] }, "status": 7 }),
            json!({ "url": ["https://ca.example/challenge/4"], "token": "token-4" }),
            json!("http-01"),
            json!(null),
        ];
        for other in others {
            for challenges in [
                json!([http_01, other]),
                json!([other, http_01]),
                json!([other, other, http_01, other]),
            ] {
                let authorization: AcmeAuthorizationResponse = serde_json::from_value(json!({
                    "identifier": { "type": "dns", "value": "status.example.com" },
                    "status": "pending",
                    "expires": "2026-12-31T00:00:00Z",
                    "challenges": challenges,
                    "wildcard": false,
                }))?;
                let [challenge] = authorization.challenges.as_slice() else {
                    return Err(format!("{other}: {:?}", authorization.challenges).into());
                };
                assert_eq!(challenge.challenge_type, "http-01", "{other}");
                assert_eq!(challenge.url, "https://ca.example/challenge/1", "{other}");
                assert_eq!(challenge.token, "token-1", "{other}");
            }
        }
        // A status the RFC does not name is read too, and is no more than another to wait on.
        for challenges in [json!(null), json!([]), json!("none"), json!({})] {
            let authorization: AcmeAuthorizationResponse =
                serde_json::from_value(json!({ "status": "on-hold", "challenges": challenges }))?;
            assert_eq!(authorization.status, "on-hold");
            assert!(authorization.challenges.is_empty(), "{challenges}");
        }
        let valid: AcmeAuthorizationResponse =
            serde_json::from_value(json!({ "status": "valid" }))?;
        assert!(valid.challenges.is_empty());
        Ok(())
    }

    /// What a problem says is read member by member: one of another type than the RFC's, or null,
    /// takes nothing from the rest.
    #[test]
    fn a_problem_says_what_can_be_read_of_it() -> TestResult {
        let caa = "urn:ietf:params:acme:error:caa";
        let detail = "CAA record for status.example.com prevents issuance";
        let of = |problem_type: &str, detail: &str| AcmeProblemDetails {
            problem_type: problem_type.to_string(),
            detail: detail.to_string(),
            subproblems: Vec::new(),
        };
        let whole = json!({ "type": caa, "detail": detail, "status": 403, "instance": "/docs/1" });
        for (said, read) in [
            (whole.clone(), of(caa, detail)),
            (
                json!({ "type": caa, "detail": detail, "status": "403" }),
                of(caa, detail),
            ),
            (
                json!({ "type": caa, "detail": detail, "status": 99_999 }),
                of(caa, detail),
            ),
            (
                json!({ "type": caa, "detail": null, "subproblems": null }),
                of(caa, ""),
            ),
            (json!({ "type": 12, "detail": detail }), of("", detail)),
            (
                json!({ "type": caa, "detail": ["one", "two"] }),
                of(caa, ""),
            ),
            (json!({ "title": "Forbidden" }), of("", "")),
            (json!({}), of("", "")),
            (
                json!({ "type": caa, "detail": "", "subproblems": [7, whole, null] }),
                AcmeProblemDetails {
                    subproblems: vec![of(caa, detail)],
                    ..of(caa, "")
                },
            ),
        ] {
            assert_eq!(
                serde_json::from_str::<AcmeProblemDetails>(&said.to_string())?,
                read,
                "{said}"
            );
            // As it is where a challenge or an order failed.
            let challenge: AcmeChallengeObject = serde_json::from_value(json!({
                "type": "dns-01",
                "url": "https://ca.example/challenge/1",
                "token": "token-1",
                "status": "invalid",
                "error": said,
            }))?;
            assert_eq!(challenge.error.as_ref(), Some(&read), "{said}");
            let order: AcmeOrderResponse = serde_json::from_value(json!({
                "status": "invalid",
                "identifiers": [{ "type": "dns", "value": "status.example.com" }],
                "authorizations": ["https://ca.example/authorization/1"],
                "finalize": "https://ca.example/order/1/finalize",
                "error": said,
            }))?;
            assert_eq!(order.error, Some(read), "{said}");
        }
        Ok(())
    }

    /// An order is read without all that it may go without, and not without what it needs.
    #[test]
    fn an_order_is_read_without_what_is_optional() -> TestResult {
        let order = |more: Value| {
            let mut answer = json!({
                "status": "processing",
                "finalize": "https://ca.example/order/1/finalize",
            });
            if let (Some(answer), Value::Object(more)) = (answer.as_object_mut(), more) {
                answer.extend(more);
            }
            serde_json::from_value::<AcmeOrderResponse>(answer)
        };
        for more in [
            json!({}),
            json!({ "expires": null, "notBefore": null, "notAfter": null }),
            json!({ "certificate": null, "error": null }),
            json!({ "error": "it went wrong", "replaces": 5, "profile": { "name": "short" } }),
        ] {
            let read = order(more.clone())?;
            assert_eq!(read.status, "processing", "{more}");
            assert_eq!(
                read.finalize, "https://ca.example/order/1/finalize",
                "{more}"
            );
            assert!(read.certificate.is_none() && read.error.is_none(), "{more}");
        }
        assert!(order(json!({ "status": null })).is_err());
        assert!(order(json!({ "finalize": null })).is_err());

        let directory = json!({
            "newNonce": "https://ca.example/new-nonce",
            "newAccount": "https://ca.example/new-account",
            "newOrder": "https://ca.example/new-order",
            "newAuthz": null,
            "renewalInfo": "https://ca.example/renewal-info",
            "meta": { "externalAccountRequired": "yes", "profiles": [] },
            "Zx9": "https://ca.example/why-this-is-here",
        });
        let directory: AcmeDirectory = serde_json::from_value(directory)?;
        assert_eq!(directory.new_order, "https://ca.example/new-order");
        assert!(serde_json::from_value::<AcmeDirectory>(json!({ "newNonce": "" })).is_err());
        Ok(())
    }
}
