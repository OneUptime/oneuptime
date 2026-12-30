//! What Node's mail providers decide before any request, pinned to what Node's
//! code returned (`tests/fixtures/node_email/checks.json`): the headers its AWS
//! signer writes, the Mailgun domains and regions it takes, the Amazon SES host
//! it sends to, and the words it refuses an incomplete config with.
use crate::email_support::{message, TestResult};
use chrono::{TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_notifications::aws_sign_in::AwsSignIn;
use ou_notifications::email::{
    AmazonSesTransport, EmailError, GraphOAuth, HttpMailApi, MailApiRequest, MailTransport,
    MailgunRegion, MailgunTransport, MicrosoftGraphTransport, PostmarkTransport, ResendTransport,
    SendGridTransport, SmtpOAuthConfig, SmtpOAuthGrant, SmtpOAuthService,
};
use ou_notifications::email_providers::{
    amazon_ses_host, is_mailgun_domain, sign_aws_request, AwsSignInput,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    sigv4: Vec<Signed>,
    mailgun_domains: Vec<Domain>,
    mailgun_regions: Vec<Region>,
    ses_hosts: Vec<Host>,
    needs: Vec<Need>,
}

#[derive(Deserialize)]
struct Signed {
    input: SignInput,
    headers: Vec<(String, String)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignInput {
    method: String,
    host: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: String,
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    region: String,
    service: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Domain {
    value: String,
    is_domain: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Region {
    value: Option<String>,
    region: String,
    base_url: String,
}

#[derive(Deserialize)]
struct Host {
    region: String,
    host: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Need {
    provider: String,
    settings: HashMap<String, String>,
    error: String,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_email/checks.json"
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn pairs(list: &[(String, String)]) -> Vec<(&str, &str)> {
    list.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

#[test]
fn a_request_is_signed_with_the_headers_nodes_signer_writes() -> TestResult {
    let fixture = fixture()?;
    assert_eq!(fixture.sigv4.len(), 4);
    let now = Utc
        .with_ymd_and_hms(2026, 12, 13, 10, 4, 5)
        .single()
        .ok_or("time")?;
    for case in &fixture.sigv4 {
        let input = &case.input;
        let (query, headers) = (pairs(&input.query), pairs(&input.headers));
        let signed = sign_aws_request(&AwsSignInput {
            method: &input.method,
            host: &input.host,
            path: &input.path,
            query: &query,
            headers: &headers,
            body: input.body.as_bytes(),
            access_key_id: &input.access_key_id,
            secret_access_key: &input.secret_access_key,
            session_token: input.session_token.as_deref(),
            region: &input.region,
            service: &input.service,
            now,
        });
        assert_eq!(signed, case.headers, "{} {}", input.method, input.path);
    }
    Ok(())
}

#[test]
fn mailgun_domains_and_regions_are_read_as_node_reads_them() -> TestResult {
    let fixture = fixture()?;
    for case in &fixture.mailgun_domains {
        assert_eq!(
            is_mailgun_domain(&case.value),
            case.is_domain,
            "{:?}",
            case.value
        );
    }
    for case in &fixture.mailgun_regions {
        let region = MailgunRegion::from_setting(case.value.as_deref());
        assert_eq!(region.as_str(), case.region, "{:?}", case.value);
        assert_eq!(region.api_base_url(), case.base_url, "{:?}", case.value);
    }
    Ok(())
}

#[test]
fn amazon_ses_is_sent_to_the_host_node_sends_to() -> TestResult {
    for case in fixture()?.ses_hosts {
        match (amazon_ses_host(&case.region), &case.host, &case.error) {
            (Ok(host), Some(node), None) => assert_eq!(&host, node),
            (Err(EmailError::Validation(words)), None, Some(node)) => assert_eq!(&words, node),
            (rust, _, _) => return Err(format!("{:?}: {rust:?}", case.region).into()),
        }
    }
    Ok(())
}

fn setting<'a>(need: &'a Need, key: &str) -> &'a str {
    need.settings.get(key).map_or("", String::as_str)
}

/// The transport a config with `need`'s settings makes: nothing listens at its
/// origin, as none may be asked.
fn transport(need: &Need) -> Result<Box<dyn MailTransport>, String> {
    let nowhere = "http://127.0.0.1:9".to_owned();
    let api = HttpMailApi::default();
    Ok(match need.provider.as_str() {
        "amazon_ses" => Box::new(AmazonSesTransport {
            region: setting(need, "region").to_owned(),
            sign_in: AwsSignIn::access_key(
                setting(need, "accessKeyId"),
                setting(need, "secretAccessKey"),
            ),
            base_url: Some(nowhere),
            api,
        }),
        "mailgun" => Box::new(MailgunTransport {
            domain: setting(need, "domain").to_owned(),
            api_key: setting(need, "apiKey").to_owned(),
            region: MailgunRegion::Us,
            base_url: nowhere,
            api,
        }),
        "postmark" => Box::new(PostmarkTransport {
            server_token: setting(need, "apiKey").to_owned(),
            base_url: nowhere,
            api,
        }),
        "resend" => Box::new(ResendTransport {
            api_key: setting(need, "apiKey").to_owned(),
            base_url: nowhere,
            api,
        }),
        "sendgrid" => Box::new(SendGridTransport {
            api_key: setting(need, "apiKey").to_owned(),
            base_url: nowhere,
            is_project_config: true,
            api,
        }),
        "microsoft_graph" => Box::new(MicrosoftGraphTransport {
            access_token: String::new(),
            oauth: Some(GraphOAuth {
                service: SmtpOAuthService::new(Arc::new(LocalCacheBackend::new(10))),
                config: SmtpOAuthConfig {
                    token_url: setting(need, "tokenUrl").to_owned(),
                    client_id: setting(need, "clientId").to_owned(),
                    scope: setting(need, "scope").to_owned(),
                    grant: SmtpOAuthGrant::ClientCredentials {
                        client_secret: setting(need, "clientSecret").to_owned(),
                    },
                },
            }),
            base_url: nowhere,
            api,
        }),
        other => return Err(format!("no transport for {other}")),
    })
}

#[tokio::test]
async fn an_incomplete_config_is_refused_in_nodes_words_before_any_request() -> TestResult {
    let fixture = fixture()?;
    assert!(fixture.needs.len() > 10);
    for need in &fixture.needs {
        let mut email = message("<p>Checked</p>");
        if need.settings.contains_key("fromEmail") {
            email.from_email = setting(need, "fromEmail").to_owned();
        }
        let sent = transport(need)?.send_mail(&email).await;
        match sent {
            Err(EmailError::Validation(words)) => {
                assert_eq!(words, need.error, "{}", need.provider)
            }
            other => return Err(format!("{}: {other:?}", need.provider).into()),
        }
    }
    // A JWT bearer grant's key is its secret: without one, the same words.
    let graph = MicrosoftGraphTransport {
        access_token: String::new(),
        oauth: Some(GraphOAuth {
            service: SmtpOAuthService::new(Arc::new(LocalCacheBackend::new(10))),
            config: SmtpOAuthConfig {
                token_url: "https://login.example/token".to_owned(),
                client_id: "c".to_owned(),
                scope: "https://graph.microsoft.com/.default".to_owned(),
                grant: SmtpOAuthGrant::JwtBearer {
                    private_key_pem: String::new(),
                    subject: None,
                },
            },
        }),
        base_url: "http://127.0.0.1:9".to_owned(),
        api: HttpMailApi::default(),
    };
    let sent = graph.send_mail(&message("<p>Checked</p>")).await;
    assert!(
        matches!(&sent, Err(EmailError::Validation(words)) if words.starts_with("Microsoft Graph transport requires OAuth credentials")),
        "{sent:?}"
    );
    Ok(())
}

#[test]
fn a_request_whose_header_cannot_be_written_is_refused() -> TestResult {
    for (name, value) in [("bad name", "1"), ("x-fine", "line\nbreak")] {
        let request = MailApiRequest {
            url: "http://127.0.0.1:9/send".to_owned(),
            headers: vec![(name.to_owned(), value.to_owned())],
            body: Vec::new(),
        };
        assert!(
            matches!(request.header_map(), Err(EmailError::Validation(_))),
            "{name}"
        );
    }
    Ok(())
}
