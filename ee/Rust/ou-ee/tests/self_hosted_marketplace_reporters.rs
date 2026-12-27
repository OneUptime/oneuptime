//! The reporters a self-hosted installation bought on a cloud marketplace bills
//! its users through (`ee/Server/Marketplace/Reporters`), against stand-ins for
//! AWS STS and the AWS Marketplace Metering Service, Azure's instance metadata
//! service and Microsoft's metering service, and Google's token endpoint and
//! Service Control: the requests are Node's, and each answer is the outcome
//! Node made of it.

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/google_service_account.rs"]
mod google_service_account;

use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    KeyPair as _, RsaKeyPair, RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256,
};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDateTime, Utc};
use fake_marketplace::{closed_origin, FakeMarketplace, Seen};
use google_service_account::service_account_key;
use ou_config::EnvSource;
use ou_ee::marketplace::{
    hour_start_of, read_batch_result, HttpSelfHostedUsageTransport, SelfHostedMarketplaceConfig,
    SelfHostedUsageOutcome, SelfHostedUsageReport, SelfHostedUsageTransport,
    AZURE_MARKETPLACE_METERING_RESOURCE,
};
use ou_notifications::email_providers::{sign_aws_request, AwsSignInput};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ROLE_ARN: &str = "arn:aws:iam::123456789012:role/oneuptime-metering";
const PRODUCT_CODE: &str = "c8qvytt92i74r7bhzi6nxunsi";
const SESSION_TOKEN: &str = "IQoJb3JpZ2luX2VjEXAMPLE-session";
const TEMPORARY_SECRET: &str = "wJalrXUtnFEMI/K7MDENG/temporary";
const WEB_IDENTITY_TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.irsa-projected-token.signature";

fn report(hour: DateTime<Utc>, quantity: u64) -> SelfHostedUsageReport {
    SelfHostedUsageReport {
        hour_start: hour,
        quantity,
        idempotency_key: "6f4273d0-23f4-5089-b09b-642cd91855fd".to_string(),
    }
}

fn this_hour() -> DateTime<Utc> {
    hour_start_of(Utc::now()) - ChronoDuration::hours(1)
}

/// STS's JSON answer to `AssumeRoleWithWebIdentity`, expiring `expires_in` from now.
fn sts_credentials(expires_in: ChronoDuration) -> Value {
    json!({
        "AssumeRoleWithWebIdentityResponse": {
            "AssumeRoleWithWebIdentityResult": {
                "Credentials": {
                    "AccessKeyId": "ASIAEXAMPLETEMP",
                    "SecretAccessKey": TEMPORARY_SECRET,
                    "SessionToken": SESSION_TOKEN,
                    "Expiration": (Utc::now() + expires_in).timestamp(),
                }
            }
        }
    })
}

struct Aws {
    sts: FakeMarketplace,
    metering: FakeMarketplace,
    transport: HttpSelfHostedUsageTransport,
    _token_file: tempfile::NamedTempFile,
}

async fn aws_fake(
    session_name: Option<&str>,
    token: &str,
) -> Result<Aws, Box<dyn std::error::Error>> {
    let token_file = tempfile::NamedTempFile::new()?;
    std::fs::write(token_file.path(), format!("{token}\n"))?;
    let sts = FakeMarketplace::default();
    let metering = FakeMarketplace::default();
    let mut env = vec![("AWS_ROLE_ARN", ROLE_ARN.to_string())];
    if let Some(name) = session_name {
        env.push(("AWS_ROLE_SESSION_NAME", name.to_string()));
    }
    let transport = HttpSelfHostedUsageTransport::from_env(
        SelfHostedMarketplaceConfig::Aws {
            product_code: PRODUCT_CODE.to_string(),
            region: "eu-west-1".to_string(),
            web_identity_token_file: token_file.path().to_string_lossy().into_owned(),
        },
        &EnvSource::from_pairs(env),
    )
    .with_token_origin(sts.serve().await?)
    .with_api_origin(metering.serve().await?);
    Ok(Aws {
        sts,
        metering,
        transport,
        _token_file: token_file,
    })
}

/// The signature AWS would compute for the request the fake received, with the
/// temporary credentials STS gave.
fn expected_authorization(seen: &Seen) -> Result<String, Box<dyn std::error::Error>> {
    let amz_date = seen.header("x-amz-date");
    let signed_at = NaiveDateTime::parse_from_str(&amz_date, "%Y%m%dT%H%M%SZ")?.and_utc();
    let host = seen.header("host");
    let content_type = seen.header("content-type");
    let target = seen.header("x-amz-target");
    let headers = sign_aws_request(&AwsSignInput {
        method: "POST",
        host: &host,
        path: "/",
        query: &[],
        headers: &[("Content-Type", &content_type), ("X-Amz-Target", &target)],
        body: seen.body.as_bytes(),
        access_key_id: "ASIAEXAMPLETEMP",
        secret_access_key: TEMPORARY_SECRET,
        session_token: Some(SESSION_TOKEN),
        region: "eu-west-1",
        service: "aws-marketplace",
        now: signed_at,
    });
    headers
        .into_iter()
        .find(|(name, _)| name == "Authorization")
        .map(|(_, value)| value)
        .ok_or_else(|| "no authorization".into())
}

#[tokio::test]
async fn aws_meters_the_hour_signed_with_the_irsa_roles_session() -> TestResult {
    let aws = aws_fake(None, WEB_IDENTITY_TOKEN).await?;
    aws.sts
        .answer_json(200, sts_credentials(ChronoDuration::hours(1)));
    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-1" }));
    let hour = this_hour();
    assert_eq!(
        aws.transport.report(&report(hour, 5)).await,
        SelfHostedUsageOutcome::Accepted {
            report_id: "mr-1".to_string()
        }
    );

    // STS AssumeRoleWithWebIdentity, as Node's credential chain asks it: the
    // projected token, the role, a session named for the reporter.
    let sts = aws.sts.last().ok_or("STS was asked")?;
    assert_eq!((sts.method.as_str(), sts.uri.as_str()), ("POST", "/"));
    assert_eq!(
        sts.header("content-type"),
        "application/x-www-form-urlencoded; charset=utf-8"
    );
    assert_eq!(sts.header("accept"), "application/json");
    assert_eq!(sts.field("Action"), "AssumeRoleWithWebIdentity");
    assert_eq!(sts.field("Version"), "2011-06-15");
    assert_eq!(sts.field("RoleArn"), ROLE_ARN);
    assert_eq!(sts.field("WebIdentityToken"), WEB_IDENTITY_TOKEN);
    assert!(sts
        .field("RoleSessionName")
        .starts_with("oneuptime-marketplace-"));

    // MeterUsage, signed with the session's credentials and token as AWS takes it.
    let meter = aws.metering.last().ok_or("AWS was sent the usage")?;
    assert_eq!(
        meter.header("x-amz-target"),
        "AWSMPMeteringService.MeterUsage"
    );
    assert_eq!(meter.header("content-type"), "application/x-amz-json-1.1");
    assert_eq!(meter.header("x-amz-security-token"), SESSION_TOKEN);
    let authorization = meter.header("authorization");
    assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=ASIAEXAMPLETEMP/"));
    assert!(authorization.contains("/eu-west-1/aws-marketplace/aws4_request"));
    assert!(authorization.contains("x-amz-security-token"));
    assert_eq!(authorization, expected_authorization(&meter)?);
    assert_eq!(
        meter.json(),
        json!({
            "ProductCode": PRODUCT_CODE,
            "Timestamp": hour.timestamp(),
            "UsageDimension": "users",
            "UsageQuantity": 5,
            "ClientToken": "6f4273d0-23f4-5089-b09b-642cd91855fd",
        })
    );

    // The session is kept until five minutes before it expires.
    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-2" }));
    aws.transport.report(&report(hour, 6)).await;
    assert_eq!(aws.sts.seen().len(), 1);
    assert_eq!(aws.transport.marketplace().as_db_str(), "AWS");
    assert_eq!(aws.transport.max_report_age(), ChronoDuration::hours(5));
    assert!(aws.transport.accepts_zero_quantity());
    assert!(format!("{:?}", aws.transport).contains("HttpSelfHostedUsageTransport"));
    Ok(())
}

#[tokio::test]
async fn the_pods_own_session_name_is_used_and_an_expired_session_is_asked_again() -> TestResult {
    let aws = aws_fake(Some("oneuptime-eks"), WEB_IDENTITY_TOKEN).await?;
    // XML, as STS answers without JSON, with an ISO expiry already past.
    let xml = format!(
        "<AssumeRoleWithWebIdentityResponse><AssumeRoleWithWebIdentityResult><Credentials>\
         <AccessKeyId>ASIAEXAMPLETEMP</AccessKeyId><SecretAccessKey>{TEMPORARY_SECRET}</SecretAccessKey>\
         <SessionToken>{SESSION_TOKEN}</SessionToken><Expiration>{}</Expiration>\
         </Credentials></AssumeRoleWithWebIdentityResult></AssumeRoleWithWebIdentityResponse>",
        (Utc::now() - ChronoDuration::minutes(1)).to_rfc3339()
    );
    aws.sts.answer(200, xml.clone());
    aws.sts.answer(200, xml);
    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-1" }));
    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-2" }));
    let hour = this_hour();
    aws.transport.report(&report(hour, 1)).await;
    aws.transport.report(&report(hour, 1)).await;
    let asked = aws.sts.seen();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].field("RoleSessionName"), "oneuptime-eks");
    Ok(())
}

#[tokio::test]
async fn a_session_sts_gives_without_an_expiry_is_kept_for_a_quarter_of_an_hour() -> TestResult {
    // XML without an Expiration, nor a session token: the keys sign as they are.
    let aws = aws_fake(None, WEB_IDENTITY_TOKEN).await?;
    aws.sts.answer(
        200,
        "<Credentials><AccessKeyId> ASIAEXAMPLETEMP </AccessKeyId>\
         <SecretAccessKey>a&amp;b</SecretAccessKey></Credentials>",
    );
    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-1" }));
    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-2" }));
    let hour = this_hour();
    assert_eq!(
        aws.transport.report(&report(hour, 1)).await.kind(),
        "accepted"
    );
    assert_eq!(
        aws.transport.report(&report(hour, 1)).await.kind(),
        "accepted"
    );
    assert_eq!(aws.sts.seen().len(), 1);
    let meter = aws.metering.last().ok_or("sent")?;
    assert!(meter.header("x-amz-security-token").is_empty());
    assert!(meter
        .header("authorization")
        .starts_with("AWS4-HMAC-SHA256 Credential=ASIAEXAMPLETEMP/"));
    // JSON with the expiry written as a date: kept until five minutes before it.
    let aws = aws_fake(None, WEB_IDENTITY_TOKEN).await?;
    let mut credentials = sts_credentials(ChronoDuration::hours(1));
    credentials["AssumeRoleWithWebIdentityResponse"]["AssumeRoleWithWebIdentityResult"]
        ["Credentials"]["Expiration"] = json!((Utc::now() + ChronoDuration::hours(1)).to_rfc3339());
    aws.sts.answer_json(200, credentials);
    aws.transport.report(&report(hour, 1)).await;
    aws.transport.report(&report(hour, 1)).await;
    assert_eq!(aws.sts.seen().len(), 1);
    Ok(())
}

#[tokio::test]
async fn each_aws_answer_is_the_outcome_node_made_of_it() -> TestResult {
    let aws = aws_fake(None, WEB_IDENTITY_TOKEN).await?;
    let hour = this_hour();
    for (status, body, kind) in [
        (
            400,
            json!({ "__type": "com.amazon#CustomerNotEntitledException", "message": "no" }),
            "not-entitled",
        ),
        (
            400,
            json!({ "__type": "CustomerNotSubscribedException" }),
            "not-entitled",
        ),
        (
            400,
            json!({ "__type": "TimestampOutOfBoundsException" }),
            "too-old",
        ),
        (
            400,
            json!({ "__type": "DuplicateRequestException" }),
            "conflict",
        ),
        (
            400,
            json!({ "__type": "IdempotencyConflictException" }),
            "conflict",
        ),
        (
            400,
            json!({ "__type": "InvalidEndpointRegionException" }),
            "setup",
        ),
        (400, json!({ "__type": "SomethingNew" }), "setup"),
        (400, json!({ "__type": "ThrottlingException" }), "retry"),
        (
            500,
            json!({ "__type": "InternalServiceErrorException" }),
            "retry",
        ),
        (503, json!({}), "retry"),
        (200, json!({}), "retry"),
    ] {
        aws.sts
            .answer_json(200, sts_credentials(ChronoDuration::hours(1)));
        aws.metering.answer_json(status, body.clone());
        let outcome = aws.transport.report(&report(hour, 3)).await;
        assert_eq!(outcome.kind(), kind, "{status} {body}");
    }
    // An expired session is retried (not flagged as a setup error), while an unknown session
    // stays a setup error; both drop the cached credentials so the next attempt asks STS again.
    for (code, expected_kind) in [
        ("ExpiredTokenException", "retry"),
        ("UnrecognizedClientException", "setup"),
    ] {
        let before = aws.sts.seen().len();
        aws.metering.answer_json(403, json!({ "__type": code }));
        assert_eq!(
            aws.transport.report(&report(hour, 3)).await.kind(),
            expected_kind,
            "{code}"
        );
        aws.sts
            .answer_json(200, sts_credentials(ChronoDuration::hours(1)));
        aws.metering
            .answer_json(200, json!({ "MeteringRecordId": "mr-3" }));
        assert_eq!(
            aws.transport.report(&report(hour, 3)).await.kind(),
            "accepted"
        );
        assert_eq!(aws.sts.seen().len(), before + 1, "{code}");
    }
    // A record AWS could never take is not sent.
    let mut long_key = report(hour, 3);
    long_key.idempotency_key = "k".repeat(65);
    let before = aws.metering.seen().len();
    let outcome = aws.transport.report(&long_key).await;
    assert!(
        matches!(&outcome, SelfHostedUsageOutcome::Setup { detail } if detail.contains("client token must be 1-64")),
        "{outcome:?}"
    );
    let too_many = report(hour, 2_147_483_648);
    assert!(matches!(
        aws.transport.report(&too_many).await,
        SelfHostedUsageOutcome::Setup { detail } if detail.contains("quantity must be a whole number")
    ));
    assert_eq!(aws.metering.seen().len(), before);
    Ok(())
}

#[tokio::test]
async fn sts_refusals_say_what_to_change_and_never_the_token() -> TestResult {
    let aws = aws_fake(None, WEB_IDENTITY_TOKEN).await?;
    let hour = this_hour();
    let echo = format!(
        "Not authorized to perform sts:AssumeRoleWithWebIdentity with {WEB_IDENTITY_TOKEN}"
    );
    for (status, body, kind, words) in [
        (
            403,
            format!("<ErrorResponse><Error><Code>AccessDenied</Code><Message>{echo}</Message></Error></ErrorResponse>"),
            "setup",
            "did not let this server assume the role",
        ),
        (
            400,
            json!({ "Error": { "Code": "InvalidIdentityToken", "Message": "No OpenIDConnect provider found" } }).to_string(),
            "setup",
            "is an identity provider in IAM. AWS STS said: No OpenIDConnect provider found.",
        ),
        (
            400,
            json!({ "Error": { "Code": "ExpiredTokenException", "Message": "Token expired!" } }).to_string(),
            "retry",
            "has expired (HTTP 400 ExpiredTokenException). It is read again on the next try. AWS STS said: Token expired!",
        ),
        (400, "<Error><Code>IDPRejectedClaim</Code></Error>".to_string(), "setup", "a claim in this server's web identity token"),
        (403, "<Error><Code>RegionDisabledException</Code></Error>".to_string(), "setup", "is not turned on in this server's Region"),
        (503, String::new(), "retry", "could not give this server credentials just now (HTTP 503)"),
        (400, "<Error><Code>Odd</Code></Error>".to_string(), "setup", "did not give this server credentials for the role"),
        (400, json!({ "Error": "not an object" }).to_string(), "setup", "(HTTP 400)."),
        (200, json!({ "AssumeRoleWithWebIdentityResponse": {} }).to_string(), "retry", "answered without credentials"),
        (200, "<Credentials><AccessKeyId>ASIA</AccessKeyId></Credentials>".to_string(), "retry", "answered without credentials"),
        (
            200,
            json!({ "AssumeRoleWithWebIdentityResponse": { "AssumeRoleWithWebIdentityResult": { "Credentials": "none" } } }).to_string(),
            "retry",
            "answered without credentials",
        ),
    ] {
        aws.sts.answer(status, body);
        let outcome = aws.transport.report(&report(hour, 1)).await;
        let (SelfHostedUsageOutcome::Setup { detail } | SelfHostedUsageOutcome::Retry { detail }) = &outcome else {
            return Err(format!("{outcome:?}").into());
        };
        assert_eq!(outcome.kind(), kind, "{detail}");
        assert!(detail.contains(words), "{detail}");
        assert!(!detail.contains(WEB_IDENTITY_TOKEN), "{detail}");
    }
    // STS's own words are cut to a line.
    aws.sts.answer_json(
        400,
        json!({ "Error": { "Code": "AccessDenied", "Message": "x ".repeat(400) } }),
    );
    let outcome = aws.transport.report(&report(hour, 1)).await;
    assert!(
        matches!(&outcome, SelfHostedUsageOutcome::Setup { detail } if detail.ends_with('…')),
        "{outcome:?}"
    );
    assert!(aws.metering.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_pod_without_a_usable_role_or_token_is_told_so() -> TestResult {
    let hour = this_hour();
    // A role that is no ARN is refused before anything is asked.
    let token_file = tempfile::NamedTempFile::new()?;
    std::fs::write(token_file.path(), WEB_IDENTITY_TOKEN)?;
    let config = |file: &str| SelfHostedMarketplaceConfig::Aws {
        product_code: PRODUCT_CODE.to_string(),
        region: "cn-north-1".to_string(),
        web_identity_token_file: file.to_string(),
    };
    let not_an_arn = HttpSelfHostedUsageTransport::from_env(
        config(&token_file.path().to_string_lossy()),
        &EnvSource::from_pairs([("AWS_ROLE_ARN", "oneuptime-metering")]),
    );
    assert!(matches!(
        not_an_arn.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Setup { detail } if detail.contains("AWS_ROLE_ARN is not the ARN of an IAM role")
    ));
    // The token is read for every exchange: missing or empty for now, retried.
    let env = EnvSource::from_pairs([("AWS_ROLE_ARN", ROLE_ARN)]);
    let missing = HttpSelfHostedUsageTransport::from_env(config("/nonexistent/irsa/token"), &env);
    assert!(matches!(
        missing.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Retry { detail } if detail.contains("could not be read")
    ));
    let empty = tempfile::NamedTempFile::new()?;
    std::fs::write(empty.path(), "  \n")?;
    let empty_token =
        HttpSelfHostedUsageTransport::from_env(config(&empty.path().to_string_lossy()), &env);
    assert!(matches!(
        empty_token.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Retry { detail } if detail.ends_with("is empty.")
    ));
    let split = tempfile::NamedTempFile::new()?;
    std::fs::write(split.path(), "one\ntwo")?;
    let split_token =
        HttpSelfHostedUsageTransport::from_env(config(&split.path().to_string_lossy()), &env);
    assert!(matches!(
        split_token.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Setup { detail } if detail.contains("is not a token")
    ));
    // STS out of reach: tried again, and the token never in the words.
    let unreachable =
        HttpSelfHostedUsageTransport::from_env(config(&token_file.path().to_string_lossy()), &env)
            .with_token_origin(closed_origin().await?);
    let outcome = unreachable.report(&report(hour, 1)).await;
    assert!(
        matches!(&outcome, SelfHostedUsageOutcome::Retry { detail } if detail.contains("AWS STS could not be reached at sts.cn-north-1.amazonaws.com.cn")),
        "{outcome:?}"
    );
    // The metering service out of reach, with credentials in hand: tried again.
    let aws = aws_fake(None, WEB_IDENTITY_TOKEN).await?;
    aws.sts
        .answer_json(200, sts_credentials(ChronoDuration::hours(1)));
    let cut_off = aws.transport.with_api_origin(closed_origin().await?);
    assert!(matches!(
        cut_off.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Retry { detail } if detail.contains("AWS Marketplace MeterUsage request failed")
    ));
    // A product code AWS never issued is not sent.
    let odd = HttpSelfHostedUsageTransport::from_env(
        SelfHostedMarketplaceConfig::Aws {
            product_code: "not a code!".to_string(),
            region: "eu-west-1".to_string(),
            web_identity_token_file: token_file.path().to_string_lossy().into_owned(),
        },
        &env,
    );
    assert!(matches!(
        odd.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Setup { detail } if detail.contains("product code is not one AWS could have issued")
    ));
    Ok(())
}

// ---------------------------------------------------------------------------
// Microsoft Marketplace (AKS)
// ---------------------------------------------------------------------------

const RESOURCE_ID: &str =
    "/subscriptions/0000/resourceGroups/rg/providers/Microsoft.KubernetesConfiguration/extensions/oneuptime";

async fn azure(
    resource_id: &str,
    plan_id: &str,
) -> Result<
    (
        FakeMarketplace,
        FakeMarketplace,
        HttpSelfHostedUsageTransport,
    ),
    Box<dyn std::error::Error>,
> {
    let imds = FakeMarketplace::default();
    let metering = FakeMarketplace::default();
    let transport = HttpSelfHostedUsageTransport::from_env(
        SelfHostedMarketplaceConfig::Azure {
            resource_id: resource_id.to_string(),
            plan_id: plan_id.to_string(),
            client_id: "11111111-2222-3333-4444-555555555555".to_string(),
        },
        &EnvSource::new(),
    )
    .with_token_origin(imds.serve().await?)
    .with_api_origin(metering.serve().await?);
    Ok((imds, metering, transport))
}

fn imds_token(expires: Value) -> Value {
    let mut body = json!({ "access_token": "mi-token", "token_type": "Bearer" });
    if let (Some(map), Value::Object(extra)) = (body.as_object_mut(), expires) {
        map.extend(extra);
    }
    body
}

#[tokio::test]
async fn microsoft_is_sent_one_usage_event_with_the_managed_identitys_token() -> TestResult {
    let (imds, metering, transport) = azure(RESOURCE_ID, "enterprise").await?;
    imds.answer_json(
        200,
        imds_token(json!({ "expires_on": (Utc::now().timestamp() + 3600).to_string() })),
    );
    metering.answer_json(
        200,
        json!({ "result": [{ "status": "Accepted", "usageEventId": "ue-1" }] }),
    );
    let hour = this_hour();
    assert_eq!(
        transport.report(&report(hour, 7)).await,
        SelfHostedUsageOutcome::Accepted {
            report_id: "ue-1".to_string()
        }
    );
    let token = imds.last().ok_or("IMDS was asked")?;
    assert_eq!(token.method, "GET");
    assert_eq!(
        token.uri,
        format!("/metadata/identity/oauth2/token?api-version=2018-02-01&client_id=11111111-2222-3333-4444-555555555555&resource={AZURE_MARKETPLACE_METERING_RESOURCE}")
    );
    assert_eq!(token.header("metadata"), "true");
    let event = metering.last().ok_or("Microsoft was sent the event")?;
    assert_eq!(event.uri, "/api/batchUsageEvent?api-version=2018-08-31");
    assert_eq!(event.header("authorization"), "Bearer mi-token");
    assert_eq!(event.header("content-type"), "application/json");
    assert!(!event.header("x-ms-requestid").is_empty());
    assert_eq!(
        event.header("x-ms-requestid"),
        event.header("x-ms-correlationid")
    );
    assert_eq!(
        event.json(),
        json!({ "request": [{
            "resourceUri": RESOURCE_ID,
            "planId": "enterprise",
            "dimension": "users",
            "quantity": 7,
            "effectiveStartTime": hour.format("%Y-%m-%dT%H:00:00.000Z").to_string(),
        }] })
    );
    // The token is kept until five minutes before it expires.
    metering.answer_json(200, json!({ "result": [{ "status": "Accepted" }] }));
    assert_eq!(
        transport.report(&report(hour, 7)).await,
        SelfHostedUsageOutcome::Accepted {
            report_id: "accepted".to_string()
        }
    );
    assert_eq!(imds.seen().len(), 1);
    assert_eq!(transport.max_report_age(), ChronoDuration::hours(23));
    assert!(!transport.accepts_zero_quantity());
    Ok(())
}

#[tokio::test]
async fn each_microsoft_status_is_the_outcome_node_made_of_it() -> TestResult {
    let (imds, metering, transport) = azure(RESOURCE_ID, "enterprise").await?;
    // A token that expires within five minutes is asked for every time.
    let hour = this_hour();
    let kept = |quantity: Value| {
        json!({ "result": [{ "status": "Duplicate", "error": {
        "message": "Already reported", "additionalInfo": { "acceptedMessage": { "usageEventId": "ue-kept", "quantity": quantity } }
    } }] })
    };
    for (body, expected) in [
        (kept(json!(7)), SelfHostedUsageOutcome::Accepted { report_id: "ue-kept".to_string() }),
        (json!({ "result": [{ "status": "Duplicate" }] }), SelfHostedUsageOutcome::Conflict {
            detail: "Duplicate (Microsoft kept another quantity for this hour, this report has 7)".to_string(),
        }),
        (kept(json!(12.5)), SelfHostedUsageOutcome::Conflict {
            detail: "Duplicate: Already reported (Microsoft kept 12.5 for this hour, this report has 7)".to_string(),
        }),
        (json!({ "result": [{ "status": "Expired" }] }), SelfHostedUsageOutcome::TooOld { detail: "Expired".to_string() }),
        (json!({ "result": [{ "status": "ResourceNotActive" }] }), SelfHostedUsageOutcome::NotEntitled { detail: "ResourceNotActive".to_string() }),
        (json!({ "result": [{ "status": "ResourceNotFound" }] }), SelfHostedUsageOutcome::NotEntitled { detail: "ResourceNotFound".to_string() }),
        (json!({ "result": [{ "status": "InvalidDimension", "error": { "message": "no such meter" } }] }), SelfHostedUsageOutcome::Setup { detail: "InvalidDimension: no such meter".to_string() }),
        (json!({ "result": [{ "status": "Error" }] }), SelfHostedUsageOutcome::Retry { detail: "Error".to_string() }),
    ] {
        imds.answer_json(200, imds_token(json!({ "expires_in": "60" })));
        metering.answer_json(200, body.clone());
        assert_eq!(transport.report(&report(hour, 7)).await, expected, "{body}");
    }
    assert_eq!(imds.seen().len(), 8);
    // No answer about the event: 401 drops the token, 400 is the operator's.
    for (status, body, kind) in [
        (401, json!({}), "retry"),
        (403, json!({}), "retry"),
        (400, json!({ "error": "bad" }), "setup"),
        (500, json!({}), "retry"),
        (200, json!({ "result": [] }), "retry"),
        (200, json!({ "result": [{ "status": "" }] }), "retry"),
    ] {
        imds.answer_json(200, imds_token(json!({})));
        metering.answer_json(status, body.clone());
        assert_eq!(
            transport.report(&report(hour, 7)).await.kind(),
            kind,
            "{status} {body}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_azure_event_microsoft_would_refuse_is_never_sent() -> TestResult {
    let hour = this_hour();
    let (_, metering, transport) = azure("/resourceGroups/rg", "").await?;
    let outcome = transport.report(&report(hour, 0)).await;
    assert!(
        matches!(&outcome, SelfHostedUsageOutcome::Setup { detail } if detail.contains("resource URI must be the ARM ID") && detail.contains("plan ID is missing") && detail.contains("quantity must be more than 0")),
        "{outcome:?}"
    );
    assert!(metering.seen().is_empty());
    // An ARM ID is the same in any case.
    let (imds, metering, transport) = azure(&RESOURCE_ID.to_uppercase(), "enterprise").await?;
    imds.answer_json(200, imds_token(json!({})));
    metering.answer_json(
        200,
        json!({ "result": [{ "status": "Accepted", "usageEventId": "ue" }] }),
    );
    assert_eq!(transport.report(&report(hour, 1)).await.kind(), "accepted");
    // The instance metadata service's own answers.
    for (status, body, kind, words) in [
        (
            400,
            json!({ "error": "invalid_request", "error_description": "Identity not found" }),
            "setup",
            "gave no token for the extension's managed identity (HTTP 400)",
        ),
        (500, json!({}), "retry", "(HTTP 500)"),
        (
            200,
            json!({ "token_type": "Bearer" }),
            "retry",
            "answered without an access token",
        ),
    ] {
        let (imds, _, transport) = azure(RESOURCE_ID, "enterprise").await?;
        imds.answer_json(status, body);
        let outcome = transport.report(&report(hour, 1)).await;
        assert_eq!(outcome.kind(), kind);
        assert!(format!("{outcome:?}").contains(words), "{outcome:?}");
    }
    let unreachable = HttpSelfHostedUsageTransport::from_env(
        SelfHostedMarketplaceConfig::Azure {
            resource_id: RESOURCE_ID.to_string(),
            plan_id: "enterprise".to_string(),
            client_id: "cid".to_string(),
        },
        &EnvSource::new(),
    )
    .with_token_origin(closed_origin().await?);
    assert!(matches!(
        unreachable.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Retry { detail } if detail.contains("is this running on AKS?")
    ));
    let (imds, _, transport) = azure(RESOURCE_ID, "enterprise").await?;
    imds.answer_json(200, imds_token(json!({})));
    let cut_off = transport.with_api_origin(closed_origin().await?);
    assert!(matches!(
        cut_off.report(&report(hour, 1)).await,
        SelfHostedUsageOutcome::Retry { detail } if detail.contains("usage event request failed")
    ));
    assert!(read_batch_result("not json").is_none());
    assert!(read_batch_result(r#"{"result":["x"]}"#).is_none());
    Ok(())
}

// ---------------------------------------------------------------------------
// Google Cloud Marketplace (GKE)
// ---------------------------------------------------------------------------

struct Google {
    endpoints: FakeMarketplace,
    transport: HttpSelfHostedUsageTransport,
    key: RsaKeyPair,
}

async fn google_fake(service_name: &str) -> Result<Google, Box<dyn std::error::Error>> {
    let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let endpoints = FakeMarketplace::default();
    let origin = endpoints.serve().await?;
    let transport = HttpSelfHostedUsageTransport::from_env(
        SelfHostedMarketplaceConfig::GoogleCloud {
            service_name: service_name.to_string(),
            consumer_id: "project_number:1234567890".to_string(),
            // As a GKE deployment's reporting secret holds it.
            reporting_key: BASE64_STD.encode(service_account_key(
                &key,
                "reporter@acme-prod.iam.gserviceaccount.com",
            )?),
            entitlement_id: None,
        },
        &EnvSource::new(),
    )
    .with_token_origin(origin.clone())
    .with_api_origin(origin);
    Ok(Google {
        endpoints,
        transport,
        key,
    })
}

fn verify_assertion(
    key: &RsaKeyPair,
    assertion: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut parts = assertion.split('.');
    let (Some(header), Some(claims), Some(signature)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err("not a JWT".into());
    };
    let public = key.public_key();
    RsaPublicKeyComponents {
        n: public.modulus().big_endian_without_leading_zero(),
        e: public.exponent().big_endian_without_leading_zero(),
    }
    .verify(
        &RSA_PKCS1_2048_8192_SHA256,
        format!("{header}.{claims}").as_bytes(),
        &URL_SAFE_NO_PAD.decode(signature)?,
    )
    .map_err(|_| "the assertion's signature does not verify")?;
    assert_eq!(
        serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(header)?)?,
        json!({ "alg": "RS256", "typ": "JWT" })
    );
    Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims)?)?)
}

#[tokio::test]
async fn google_is_checked_then_reported_with_the_reporting_keys_token() -> TestResult {
    let google = google_fake("oneuptime.endpoints.acme-prod.cloud.goog").await?;
    google.endpoints.answer_json(
        200,
        json!({ "access_token": "ya29.token", "expires_in": 3599 }),
    );
    google
        .endpoints
        .answer_json(200, json!({ "operationId": "x" }));
    google.endpoints.answer_json(200, json!({}));
    let hour = this_hour();
    assert_eq!(
        google.transport.report(&report(hour, 9)).await,
        SelfHostedUsageOutcome::Accepted {
            report_id: "6f4273d0-23f4-5089-b09b-642cd91855fd".to_string()
        }
    );
    let seen = google.endpoints.seen();
    assert_eq!(seen.len(), 3);
    // The JWT-bearer exchange: an RS256 assertion signed with the reporting key.
    assert_eq!(seen[0].uri, "/token");
    assert_eq!(
        seen[0].header("content-type"),
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        seen[0].field("grant_type"),
        "urn:ietf:params:oauth:grant-type:jwt-bearer"
    );
    let claims = verify_assertion(&google.key, &seen[0].field("assertion"))?;
    assert_eq!(claims["iss"], "reporter@acme-prod.iam.gserviceaccount.com");
    assert_eq!(
        claims["scope"],
        "https://www.googleapis.com/auth/cloud-platform"
    );
    assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
    assert_eq!(
        claims["exp"].as_i64().unwrap_or_default() - claims["iat"].as_i64().unwrap_or_default(),
        3600
    );
    let operation = json!({
        "operationId": "6f4273d0-23f4-5089-b09b-642cd91855fd",
        "operationName": "OneUptime Enterprise usage",
        "consumerId": "project_number:1234567890",
        "startTime": hour.format("%Y-%m-%dT%H:00:00.000Z").to_string(),
        "endTime": (hour + ChronoDuration::hours(1)).format("%Y-%m-%dT%H:00:00.000Z").to_string(),
        "metricValueSets": [{
            "metricName": "oneuptime.endpoints.acme-prod.cloud.goog/users",
            "metricValues": [{ "int64Value": "9" }],
        }],
    });
    assert_eq!(
        seen[1].uri,
        "/v1/services/oneuptime.endpoints.acme-prod.cloud.goog:check"
    );
    assert_eq!(seen[1].header("authorization"), "Bearer ya29.token");
    assert_eq!(seen[1].json(), json!({ "operation": operation }));
    assert_eq!(
        seen[2].uri,
        "/v1/services/oneuptime.endpoints.acme-prod.cloud.goog:report"
    );
    assert_eq!(seen[2].json(), json!({ "operations": [operation] }));
    // The token is kept while it has more than two minutes to go.
    google.transport.report(&report(hour, 9)).await;
    assert_eq!(
        google
            .endpoints
            .seen()
            .iter()
            .filter(|s| s.uri == "/token")
            .count(),
        1
    );
    // One that has less is asked for again, before the next call.
    let short = google_fake("oneuptime.endpoints.acme-prod.cloud.goog").await?;
    short
        .endpoints
        .answer_json(200, json!({ "access_token": "short", "expires_in": 60 }));
    short.endpoints.answer_json(200, json!({}));
    short
        .endpoints
        .answer_json(200, json!({ "access_token": "fresh" }));
    short.endpoints.answer_json(200, json!({}));
    assert_eq!(
        short.transport.report(&report(hour, 9)).await.kind(),
        "accepted"
    );
    let asked: Vec<String> = short
        .endpoints
        .seen()
        .iter()
        .map(|s| s.uri.clone())
        .collect();
    assert_eq!(
        asked,
        vec![
            "/token".to_string(),
            "/v1/services/oneuptime.endpoints.acme-prod.cloud.goog:check".to_string(),
            "/token".to_string(),
            "/v1/services/oneuptime.endpoints.acme-prod.cloud.goog:report".to_string(),
        ]
    );
    assert_eq!(
        short.endpoints.last().map(|s| s.header("authorization")),
        Some("Bearer fresh".to_string())
    );
    assert_eq!(google.transport.max_report_age(), ChronoDuration::hours(23));
    assert!(google.transport.accepts_zero_quantity());
    Ok(())
}

#[tokio::test]
async fn each_service_control_answer_is_the_outcome_node_made_of_it() -> TestResult {
    let google = google_fake("svc.example.com").await?;
    let hour = this_hour();
    let token = json!({ "access_token": "t", "expires_in": 3600 });
    google.endpoints.answer_json(200, token.clone());
    for (answers, kind, words) in [
        (
            vec![(
                200,
                json!({ "checkErrors": [{ "code": "SERVICE_NOT_ACTIVATED", "detail": "cancelled" }] }),
            )],
            "not-entitled",
            "SERVICE_NOT_ACTIVATED: cancelled",
        ),
        (
            vec![(
                200,
                json!({ "checkErrors": [{ "code": "SERVICE_STATUS_UNAVAILABLE", "detail": "try later" }] }),
            )],
            "retry",
            "SERVICE_STATUS_UNAVAILABLE: try later",
        ),
        (
            vec![(
                200,
                json!({ "checkErrors": [{ "code": "BILLING_STATUS_UNAVAILABLE" }] }),
            )],
            "retry",
            "BILLING_STATUS_UNAVAILABLE",
        ),
        (
            vec![(
                200,
                json!({ "checkErrors": [{ "code": "QUOTA_CHECK_UNAVAILABLE" }] }),
            )],
            "retry",
            "QUOTA_CHECK_UNAVAILABLE",
        ),
        (
            vec![(
                200,
                json!({ "checkErrors": [{ "code": "NAMESPACE_LOOKUP_UNAVAILABLE" }] }),
            )],
            "retry",
            "NAMESPACE_LOOKUP_UNAVAILABLE",
        ),
        (
            vec![(
                200,
                json!({ "checkErrors": [{ "code": "CLIENT_APP_BLOCKED" }] }),
            )],
            "setup",
            "CLIENT_APP_BLOCKED",
        ),
        (
            vec![
                (200, json!({})),
                (
                    200,
                    json!({ "reportErrors": [{ "status": { "code": 14, "message": "unavailable" } }] }),
                ),
            ],
            "retry",
            "14: unavailable",
        ),
        (
            vec![
                (200, json!({})),
                (
                    200,
                    json!({ "reportErrors": [{ "status": { "code": 3, "message": "bad metric" } }] }),
                ),
            ],
            "setup",
            "3: bad metric",
        ),
        (vec![(503, json!({}))], "retry", "HTTP 503"),
        (
            vec![(403, json!({ "error": "denied" }))],
            "setup",
            "HTTP 403",
        ),
        (
            vec![(200, json!({})), (500, json!({}))],
            "retry",
            ":report, HTTP 500",
        ),
    ] {
        for (status, body) in answers {
            google.endpoints.answer_json(status, body);
        }
        let outcome = google.transport.report(&report(hour, 9)).await;
        assert_eq!(outcome.kind(), kind, "{outcome:?}");
        assert!(format!("{outcome:?}").contains(words), "{outcome:?}");
    }
    // The token endpoint's own answers.
    for (status, body, kind) in [
        (400, json!({ "error": "invalid_grant" }), "setup"),
        (503, json!({}), "retry"),
        (200, json!({ "token_type": "Bearer" }), "setup"),
    ] {
        let google = google_fake("svc.example.com").await?;
        google.endpoints.answer_json(status, body);
        let outcome = google.transport.report(&report(hour, 9)).await;
        assert_eq!(outcome.kind(), kind, "{outcome:?}");
        assert!(format!("{outcome:?}").contains("Could not get a Google access token"));
    }
    let google = google_fake("svc.example.com").await?;
    let cut_off = google.transport.with_token_origin(closed_origin().await?);
    assert_eq!(cut_off.report(&report(hour, 9)).await.kind(), "retry");
    let google = google_fake("svc.example.com").await?;
    google.endpoints.answer_json(200, token);
    let cut_off = google.transport.with_api_origin(closed_origin().await?);
    assert!(matches!(
        cut_off.report(&report(hour, 9)).await,
        SelfHostedUsageOutcome::Retry { detail } if detail.contains("Google Cloud API request failed (POST")
    ));
    Ok(())
}

#[tokio::test]
async fn a_reporting_key_that_is_none_reports_nothing() {
    let transport = HttpSelfHostedUsageTransport::from_env(
        SelfHostedMarketplaceConfig::GoogleCloud {
            service_name: "svc".to_string(),
            consumer_id: "project_number:1".to_string(),
            reporting_key: "{}".to_string(),
            entitlement_id: None,
        },
        &EnvSource::new(),
    )
    .with_api_origin("http://127.0.0.1:9");
    assert!(matches!(
        transport.report(&report(this_hour(), 1)).await,
        SelfHostedUsageOutcome::Setup { detail } if detail.contains("REPORTING_KEY is not a service account key")
    ));
}
