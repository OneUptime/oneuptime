//! The DNS providers that add `HOST`'s TXT record for DNS-01 (#12984), asked as their APIs
//! answer: a loopback server in place of Cloudflare and of Amazon Route 53, so no request leaves
//! the test. Node's `AcmeDnsProviders.test.ts`. Route 53's record also proves a name up to the
//! certificate the in-process ACME server issues (Cloudflare's: `ou-app`'s
//! `custom_domain_certificates`).

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_config::EnvSource;
use ou_frontend_host::acme::{AcmeOrderOptions, InMemoryAcmeStorage};
use ou_frontend_host::acme_testing::{
    executor_proving_with, ChallengeCheck, MockAcmeServer, TxtRecords,
};
use ou_frontend_host::dns01::{
    read_provider, AcmeDnsProvider, AcmeDnsRecord, CloudflareDns, Route53Dns, Route53Keys,
    ServerAwsCredentials,
};
use ou_frontend_host::tls::compile_certified_key;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One request a provider's API was asked.
#[derive(Debug, Clone)]
struct Asked {
    /// `GET /zones?name=example.com`.
    line: String,
    headers: HashMap<String, String>,
    body: String,
}

type Answer = Arc<dyn Fn(&Asked) -> (u16, String) + Send + Sync>;

#[derive(Clone)]
struct ApiState {
    asked: Arc<Mutex<Vec<Asked>>>,
    answer: Answer,
}

/// An API that answers each request as `answer` says, and keeps them all.
struct FakeApi {
    url: String,
    state: ApiState,
    task: JoinHandle<()>,
}

impl fmt::Debug for FakeApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeApi").field("url", &self.url).finish()
    }
}

impl Drop for FakeApi {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn answered(State(state): State<ApiState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_else(|_| Bytes::new());
    let asked = Asked {
        line: format!("{} {}", parts.method, parts.uri),
        headers: parts
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.to_string(),
                    String::from_utf8_lossy(value.as_bytes()).to_string(),
                )
            })
            .collect(),
        body: String::from_utf8_lossy(&body).to_string(),
    };
    let (status, body) = (state.answer)(&asked);
    state.asked.lock().push(asked);
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        body,
    )
        .into_response()
}

impl FakeApi {
    async fn start<F>(answer: F) -> std::io::Result<Self>
    where
        F: Fn(&Asked) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let state = ApiState {
            asked: Arc::default(),
            answer: Arc::new(answer),
        };
        let app = Router::new().fallback(answered).with_state(state.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { url, state, task })
    }

    fn asked(&self) -> Vec<Asked> {
        self.state.asked.lock().clone()
    }

    fn lines(&self) -> Vec<String> {
        self.asked().into_iter().map(|asked| asked.line).collect()
    }

    fn cloudflare(&self) -> Result<CloudflareDns, String> {
        Ok(CloudflareDns::new("token-1")?.with_api(self.url.clone()))
    }

    fn route53(&self, zone: Option<&str>) -> Result<Route53Dns, String> {
        Ok(route53(Some(keys()), zone, Err("no role"))?.with_api(
            self.url.clone(),
            Duration::from_millis(5),
            Duration::from_secs(5),
        ))
    }
}

fn record() -> AcmeDnsRecord {
    AcmeDnsRecord {
        name: "_acme-challenge.oneuptime.example.com".to_string(),
        value: "txt-value-digest".to_string(),
    }
}

fn answer(status: u16, body: &Value) -> (u16, String) {
    (status, body.to_string())
}

// ---------------------------------------------------------------------------------------
// Cloudflare
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn cloudflare_adds_the_record_in_hosts_zone_and_removes_it_by_its_id() -> TestResult {
    let api = FakeApi::start(|asked| match asked.line.as_str() {
        "GET /zones?name=oneuptime.example.com" => {
            answer(200, &json!({ "success": true, "result": [] }))
        }
        "GET /zones?name=example.com" => answer(
            200,
            &json!({ "success": true, "result": [{ "id": "zone-1", "name": "example.com" }] }),
        ),
        line if line.starts_with("POST ") || line.starts_with("DELETE ") => answer(
            200,
            &json!({ "success": true, "result": { "id": "record-1" } }),
        ),
        _ => answer(404, &json!({ "success": false, "errors": [] })),
    })
    .await?;
    let cloudflare = api.cloudflare()?;
    cloudflare.add_txt_record(&record()).await?;
    cloudflare.remove_txt_record(&record()).await?;
    assert_eq!(
        api.lines(),
        [
            "GET /zones?name=oneuptime.example.com",
            "GET /zones?name=example.com",
            "POST /zones/zone-1/dns_records",
            "DELETE /zones/zone-1/dns_records/record-1",
        ]
    );
    let asked = api.asked();
    assert_eq!(
        serde_json::from_str::<Value>(&asked[2].body)?,
        json!({
            "type": "TXT",
            "name": "_acme-challenge.oneuptime.example.com",
            "content": "txt-value-digest",
            "ttl": 120,
        })
    );
    assert_eq!(asked[0].headers["authorization"], "Bearer token-1");
    Ok(())
}

#[tokio::test]
async fn cloudflare_removes_a_record_another_process_added() -> TestResult {
    let api = FakeApi::start(|asked| match asked.line.as_str() {
        "GET /zones?name=oneuptime.example.com" => answer(
            200,
            &json!({ "success": true, "result": [{ "id": "zone-1", "name": "OneUptime.example.com" }] }),
        ),
        line if line.starts_with("GET ") => answer(
            200,
            &json!({ "success": true, "result": [
                { "id": "record-1", "content": "\"txt-value-digest\"" },
                { "id": "record-2", "content": "another order's value" },
            ] }),
        ),
        // Gone meanwhile: nothing to do.
        _ => answer(
            404,
            &json!({ "success": false, "errors": [{ "code": 81044, "message": "Record does not exist." }] }),
        ),
    })
    .await?;
    api.cloudflare()?.remove_txt_record(&record()).await?;
    assert_eq!(
        api.lines(),
        [
            "GET /zones?name=oneuptime.example.com",
            "GET /zones/zone-1/dns_records?type=TXT&name=_acme-challenge.oneuptime.example.com",
            "DELETE /zones/zone-1/dns_records/record-1",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn cloudflares_refusal_says_what_the_token_needs() -> TestResult {
    let api = FakeApi::start(|asked| {
        if asked.line.starts_with("GET ") {
            answer(
                200,
                &json!({ "success": true, "result": [{ "id": "zone-1", "name": "oneuptime.example.com" }] }),
            )
        } else {
            answer(
                403,
                &json!({ "success": false, "errors": [{ "code": 10000, "message": "Authentication error" }] }),
            )
        }
    })
    .await?;
    assert_eq!(
        api.cloudflare()?.add_txt_record(&record()).await,
        Err("Cloudflare refused to add the TXT record _acme-challenge.oneuptime.example.com: Authentication error (10000). Check ACME_DNS_CLOUDFLARE_API_TOKEN: an API token of the Cloudflare account whose zone holds HOST, with Zone > Zone > Read and Zone > DNS > Edit for that zone.".to_string())
    );

    let empty = FakeApi::start(|_| answer(200, &json!({ "success": true, "result": [] }))).await?;
    let refusal = empty.cloudflare()?.add_txt_record(&record()).await;
    assert!(
        matches!(&refusal, Err(words) if words.starts_with("Cloudflare has no zone that holds _acme-challenge.oneuptime.example.com, as far as ACME_DNS_CLOUDFLARE_API_TOKEN may see.")),
        "{refusal:?}"
    );

    // No JSON at all: its status says what happened.
    let broken = FakeApi::start(|_| (502, "<html>Bad gateway</html>".to_string())).await?;
    assert_eq!(
        broken.cloudflare()?.add_txt_record(&record()).await,
        Err("Cloudflare refused to find the zone of _acme-challenge.oneuptime.example.com: it answered 502.".to_string())
    );
    Ok(())
}

/// An address nothing listens on.
async fn closed_port() -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    Ok(format!("http://{}", listener.local_addr()?))
}

#[tokio::test]
async fn an_api_out_of_reach_says_which_and_how_to_let_it_be_asked() -> TestResult {
    let nowhere = closed_port().await?;
    let cloudflare = CloudflareDns::new("token-1")?.with_api(nowhere.clone());
    assert_eq!(
        cloudflare.add_txt_record(&record()).await,
        Err("OneUptime could not reach Cloudflare's API (api.cloudflare.com) to find the zone of _acme-challenge.oneuptime.example.com: ECONNREFUSED. Let this server make HTTPS requests to api.cloudflare.com, or set HTTPS_PROXY to the proxy it must go through.".to_string())
    );
    let route53 = route53(Some(keys()), Some("Z0123456789ABC"), Err("no role"))?.with_api(
        nowhere,
        Duration::from_millis(5),
        Duration::from_secs(5),
    );
    assert_eq!(
        route53.remove_txt_record(&record()).await,
        Err("OneUptime could not reach Amazon Route 53 (route53.amazonaws.com) to remove the TXT record _acme-challenge.oneuptime.example.com: ECONNREFUSED. Let this server make HTTPS requests to route53.amazonaws.com, or set HTTPS_PROXY to the proxy it must go through.".to_string())
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Amazon Route 53
// ---------------------------------------------------------------------------------------

/// The server's own AWS credentials, as the test says they are.
#[derive(Debug)]
struct Role(Result<Route53Keys, String>);

#[async_trait]
impl ServerAwsCredentials for Role {
    async fn aws_keys(&self) -> Result<Route53Keys, String> {
        self.0.clone()
    }
}

fn keys() -> Route53Keys {
    Route53Keys {
        access_key_id: "AKIDEXAMPLE".to_string(),
        secret_access_key: "secret-access-key-example".to_string(),
        session_token: None,
    }
}

fn route53(
    given: Option<Route53Keys>,
    zone: Option<&str>,
    role: Result<Route53Keys, &str>,
) -> Result<Route53Dns, String> {
    Route53Dns::new(
        given,
        zone,
        Arc::new(Role(role.map_err(ToString::to_string))),
    )
}

fn xml(status: u16, body: &str) -> (u16, String) {
    (
        status,
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{body}"),
    )
}

/// `ListHostedZonesByName`'s answer: each zone's ID, its name, and whether it is private.
fn hosted_zones(zones: &[(&str, &str, bool)]) -> (u16, String) {
    let zones: String = zones
        .iter()
        .map(|(id, name, is_private)| {
            format!("<HostedZone><Id>/hostedzone/{id}</Id><Name>{name}.</Name><CallerReference>ref</CallerReference><Config><PrivateZone>{is_private}</PrivateZone></Config><ResourceRecordSetCount>3</ResourceRecordSetCount></HostedZone>")
        })
        .collect();
    xml(200, &format!("<ListHostedZonesByNameResponse xmlns=\"https://route53.amazonaws.com/doc/2013-04-01/\"><HostedZones>{zones}</HostedZones><IsTruncated>false</IsTruncated><MaxItems>10</MaxItems></ListHostedZonesByNameResponse>"))
}

fn change_info(status: &str) -> (u16, String) {
    xml(200, &format!("<ChangeResourceRecordSetsResponse xmlns=\"https://route53.amazonaws.com/doc/2013-04-01/\"><ChangeInfo><Id>/change/C0001</Id><Status>{status}</Status><SubmittedAt>2026-12-04T12:07:00.000Z</SubmittedAt></ChangeInfo></ChangeResourceRecordSetsResponse>"))
}

fn aws_error(status: u16, code: &str, message: &str) -> (u16, String) {
    xml(status, &format!("<ErrorResponse xmlns=\"https://route53.amazonaws.com/doc/2013-04-01/\"><Error><Type>Sender</Type><Code>{code}</Code><Message>{message}</Message></Error><RequestId>request-1</RequestId></ErrorResponse>"))
}

#[tokio::test]
async fn route_53_adds_the_record_in_hosts_public_zone_and_waits_until_it_is_served() -> TestResult
{
    let polls = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&polls);
    let api = FakeApi::start(move |asked| {
        if asked.line.contains("dnsname=oneuptime.example.com") {
            return hosted_zones(&[
                ("ZPRIVATE1", "oneuptime.example.com", true),
                ("ZOTHER1", "oneuptime.example.net", false),
            ]);
        }
        if asked.line.contains("dnsname=example.com") {
            return hosted_zones(&[("Z0123456789ABC", "example.com", false)]);
        }
        if asked.line.starts_with("POST ") {
            return change_info("PENDING");
        }
        *counted.lock() += 1;
        change_info(if *counted.lock() < 3 {
            "PENDING"
        } else {
            "INSYNC"
        })
    })
    .await?;
    api.route53(None)?.add_txt_record(&record()).await?;
    assert_eq!(
        api.lines(),
        [
            "GET /2013-04-01/hostedzonesbyname?dnsname=oneuptime.example.com&maxitems=10",
            "GET /2013-04-01/hostedzonesbyname?dnsname=example.com&maxitems=10",
            "POST /2013-04-01/hostedzone/Z0123456789ABC/rrset",
            "GET /2013-04-01/change/C0001",
            "GET /2013-04-01/change/C0001",
            "GET /2013-04-01/change/C0001",
        ]
    );
    let asked = api.asked();
    let change = &asked[2].body;
    for part in [
        "<Action>UPSERT</Action>",
        "<Name>_acme-challenge.oneuptime.example.com</Name><Type>TXT</Type>",
        "<Value>\"txt-value-digest\"</Value>",
    ] {
        assert!(change.contains(part), "{part}: {change}");
    }
    for (request, signs) in [(0, "host;x-amz-date"), (2, "content-type;host;x-amz-date")] {
        let authorization = &asked[request].headers["authorization"];
        assert!(
            authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"),
            "{authorization}"
        );
        assert!(
            authorization.contains(&format!(
                "/us-east-1/route53/aws4_request, SignedHeaders={signs}, Signature="
            )),
            "{authorization}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn route_53_takes_the_zone_it_is_given_and_the_servers_own_credentials() -> TestResult {
    let api = FakeApi::start(|asked| {
        change_info(if asked.line.starts_with("POST ") {
            "PENDING"
        } else {
            "INSYNC"
        })
    })
    .await?;
    // As Route 53 writes the ID, too.
    route53(
        None,
        Some("/hostedzone/Z0123456789ABC"),
        Ok(Route53Keys {
            access_key_id: "ASIAROLEEXAMPLE".to_string(),
            secret_access_key: "secret".to_string(),
            session_token: Some("session-1".to_string()),
        }),
    )?
    .with_api(
        api.url.clone(),
        Duration::from_millis(5),
        Duration::from_secs(5),
    )
    .add_txt_record(&record())
    .await?;
    assert_eq!(
        api.lines(),
        [
            "POST /2013-04-01/hostedzone/Z0123456789ABC/rrset",
            "GET /2013-04-01/change/C0001",
        ]
    );
    let asked = api.asked();
    assert_eq!(asked[0].headers["x-amz-security-token"], "session-1");
    assert!(asked[0].headers["authorization"].contains("Credential=ASIAROLEEXAMPLE/"));
    Ok(())
}

#[tokio::test]
async fn route_53_removes_the_record_and_one_that_is_gone_is_nothing_to_do() -> TestResult {
    let api = FakeApi::start(|_| {
        xml(400, "<InvalidChangeBatch xmlns=\"https://route53.amazonaws.com/doc/2013-04-01/\"><Messages><Message>Tried to delete resource record set [name='_acme-challenge.oneuptime.example.com.', type='TXT'] but it was not found</Message></Messages><RequestId>request-1</RequestId></InvalidChangeBatch>")
    })
    .await?;
    api.route53(Some("Z0123456789ABC"))?
        .remove_txt_record(&record())
        .await?;
    assert_eq!(
        api.lines(),
        ["POST /2013-04-01/hostedzone/Z0123456789ABC/rrset"]
    );
    assert!(api.asked()[0].body.contains("<Action>DELETE</Action>"));
    Ok(())
}

#[tokio::test]
async fn route_53s_refusal_says_awss_words_and_what_to_check() -> TestResult {
    for (code, message, words) in [
        (
            "AccessDenied",
            "User: arn:aws:iam::123456789012:user/oneuptime is not authorized to perform: route53:ChangeResourceRecordSets",
            "Amazon Route 53 refused to add the TXT record _acme-challenge.oneuptime.example.com: User: arn:aws:iam::123456789012:user/oneuptime is not authorized to perform: route53:ChangeResourceRecordSets (AccessDenied). The IAM user or role needs route53:ListHostedZonesByName, route53:ChangeResourceRecordSets and route53:GetChange, on HOST's hosted zone.",
        ),
        (
            "InvalidClientTokenId",
            "The security token included in the request is invalid.",
            "Amazon Route 53 refused to add the TXT record _acme-challenge.oneuptime.example.com: The security token included in the request is invalid (InvalidClientTokenId). Check ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or the IAM role of the server when they are empty.",
        ),
    ] {
        let api = FakeApi::start(move |_| aws_error(403, code, message)).await?;
        assert_eq!(
            api.route53(Some("Z0123456789ABC"))?
                .add_txt_record(&record())
                .await,
            Err(words.to_string())
        );
    }

    let private = FakeApi::start(|_| hosted_zones(&[("ZPRIVATE1", "example.com", true)])).await?;
    let refusal = private.route53(None)?.add_txt_record(&record()).await;
    assert!(
        matches!(&refusal, Err(words) if words.starts_with("Amazon Route 53 has no public hosted zone that holds _acme-challenge.oneuptime.example.com, as far as these AWS credentials may see. Set ACME_DNS_ROUTE53_HOSTED_ZONE_ID")),
        "{refusal:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_change_route_53_does_not_serve_in_time_fails_the_order() -> TestResult {
    let api = FakeApi::start(|_| change_info("PENDING")).await?;
    let route53 = route53(Some(keys()), Some("Z0123456789ABC"), Err("no role"))?.with_api(
        api.url.clone(),
        Duration::from_millis(5),
        Duration::from_millis(20),
    );
    assert_eq!(
        route53.add_txt_record(&record()).await,
        Err("Amazon Route 53 did not serve the TXT record _acme-challenge.oneuptime.example.com within 3 minutes of adding it (change C0001 is still PENDING). OneUptime orders again by itself.".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn route_53_without_any_aws_credentials_says_how_to_give_them() -> TestResult {
    let api = FakeApi::start(|_| change_info("INSYNC")).await?;
    let route53 = route53(
        None,
        Some("Z0123456789ABC"),
        Err("no IAM role is attached to this server"),
    )?
    .with_api(
        api.url.clone(),
        Duration::from_millis(5),
        Duration::from_secs(5),
    );
    assert_eq!(
        route53.add_txt_record(&record()).await,
        Err("OneUptime found no AWS credentials to change HOST's DNS records in Amazon Route 53 with: no IAM role is attached to this server. Set ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or give the server an IAM role that may.".to_string())
    );
    assert!(api.asked().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Up to the certificate
// ---------------------------------------------------------------------------------------

/// What a change of Route 53's asks: its action, and the record's name and value.
fn change_of(body: &str) -> Option<(String, String, String)> {
    let tag = |name: &str| {
        let (_, after) = body.split_once(&format!("<{name}>"))?;
        let (inside, _) = after.split_once(&format!("</{name}>"))?;
        Some(inside.to_string())
    };
    let value = tag("Value")?.trim_matches('"').to_string();
    Some((tag("Action")?, tag("Name")?, value))
}

#[tokio::test]
async fn route_53s_record_proves_hosts_name_up_to_its_certificate() -> TestResult {
    // A Route 53 that serves the TXT records its changes add, until a change removes them.
    let records: TxtRecords = Arc::default();
    let served = Arc::clone(&records);
    let api = FakeApi::start(move |asked| {
        if asked.line.starts_with("GET /2013-04-01/hostedzonesbyname") {
            return hosted_zones(&[("Z0123456789ABC", "example.com", false)]);
        }
        let Some((action, name, value)) = change_of(&asked.body) else {
            return change_info("INSYNC");
        };
        if action == "UPSERT" {
            served.lock().insert(name, value);
        } else {
            served.lock().remove(&name);
        }
        change_info("PENDING")
    })
    .await?;
    // The CA finds nothing on port 80: the TXT record is all it has.
    let ca = MockAcmeServer::start(ChallengeCheck::Dns(Arc::clone(&records))).await?;
    let route53: Arc<dyn AcmeDnsProvider> = Arc::new(api.route53(None)?);
    let issued = executor_proving_with(&ca.directory_url(), Some(route53))
        .issue_certificate(
            "oneuptime.example.com",
            &InMemoryAcmeStorage::new(),
            &AcmeOrderOptions::default(),
        )
        .await?;

    assert_eq!(ca.validated_domains(), ["oneuptime.example.com"]);
    compile_certified_key(&issued.certificate_pem, &issued.private_key_pem)?;
    // The record was served before the CA looked, and is gone once it has.
    let lines = api.lines();
    let added = lines
        .iter()
        .position(|line| line == "POST /2013-04-01/hostedzone/Z0123456789ABC/rrset")
        .ok_or("no record was added")?;
    assert_eq!(
        lines.get(added + 1).map(String::as_str),
        Some("GET /2013-04-01/change/C0001"),
        "{lines:?}"
    );
    let changes: Vec<String> = api
        .asked()
        .iter()
        .filter_map(|asked| Some(change_of(&asked.body)?.0))
        .collect();
    assert_eq!(changes, ["UPSERT", "DELETE"]);
    assert!(records.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn dns01_debug_redaction_url_errors_non_json_and_provider_env_edge_cases() -> TestResult {
    // 1. Debug redacts secrets on CloudflareDns and Route53Keys.
    let cf = CloudflareDns::new("cf-secret-token")?;
    let cf_dbg = format!("{cf:?}");
    assert!(cf_dbg.contains("CloudflareDns"));
    assert!(!cf_dbg.contains("cf-secret-token"));
    let r53_keys = keys();
    let r53_dbg = format!("{r53_keys:?}");
    assert!(r53_dbg.contains("Route53Keys"));
    assert!(!r53_dbg.contains(&r53_keys.secret_access_key));

    // 2. read_provider with explicit Route53 keys pair.
    let env = EnvSource::from_pairs([
        ("ACME_DNS_PROVIDER", "route53"),
        ("ACME_DNS_ROUTE53_ACCESS_KEY_ID", "AKIAEXAMPLE"),
        ("ACME_DNS_ROUTE53_SECRET_ACCESS_KEY", "secret-key"),
    ]);
    let provider = read_provider(&env)?.ok_or("route53 provider")?;
    assert_eq!(provider.title(), "Amazon Route 53");

    // 3. Cloudflare invalid API URL, non-object JSON, string error code, and missing code.
    let bad_url_cf = CloudflareDns::new("tok")?.with_api("://not-a-valid-url");
    assert!(bad_url_cf.add_txt_record(&record()).await.is_err());

    let non_obj_api = FakeApi::start(|_| (500, "[1,2,3]".to_string())).await?;
    let err = non_obj_api
        .cloudflare()?
        .add_txt_record(&record())
        .await
        .err()
        .ok_or("expected 500 error")?;
    assert!(err.contains("500"), "{err}");

    let str_code_api = FakeApi::start(|_| {
        answer(
            400,
            &json!({
                "success": false,
                "errors": [
                    { "code": "E_CUSTOM", "message": "String code failure." },
                    { "message": "No code failure." }
                ]
            }),
        )
    })
    .await?;
    let err = str_code_api
        .cloudflare()?
        .add_txt_record(&record())
        .await
        .err()
        .ok_or("expected 400 error")?;
    assert!(err.contains("String code failure (E_CUSTOM)"), "{err}");
    assert!(err.contains("No code failure"), "{err}");

    // 4. Route53 invalid API URL, 403 without AccessDenied code, empty error body, unclosed XML tag,
    // and empty change ID (skips wait_until_in_sync).
    let bad_url_r53 = route53(Some(keys()), Some("Z123456"), Err("no role"))?.with_api(
        "://bad-url",
        Duration::from_millis(5),
        Duration::from_secs(1),
    );
    assert!(bad_url_r53.add_txt_record(&record()).await.is_err());

    let r53_403 = FakeApi::start(|_| {
        (
            403,
            "<Error><Code>OtherForbidden</Code></Error>".to_string(),
        )
    })
    .await?;
    let err = r53_403
        .route53(Some("Z123456"))?
        .add_txt_record(&record())
        .await
        .err()
        .ok_or("expected 403 error")?;
    assert!(err.contains("it answered 403"), "{err}");
    assert!(err.contains("(OtherForbidden)"), "{err}");

    let r53_500 = FakeApi::start(|_| (500, "<Error><Unclosed>broken".to_string())).await?;
    let err = r53_500
        .route53(Some("Z123456"))?
        .add_txt_record(&record())
        .await
        .err()
        .ok_or("expected 500 error")?;
    assert!(err.contains("it answered 500"), "{err}");

    let r53_no_change_id =
        FakeApi::start(|_| (200, "<ChangeResourceRecordSetsResponse/>".to_string())).await?;
    r53_no_change_id
        .route53(Some("Z123456"))?
        .add_txt_record(&record())
        .await?;

    Ok(())
}
