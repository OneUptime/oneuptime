//! How a connection to AWS Security Hub signs in when an access key of its own is not all: to an
//! IAM role, or as the server. The keys come from a fake sign-in, as the platform's would give them.

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_security_connectors::aws_security_hub::{signs_in_as_the_server, AwsSecurityHubConnector};
use ou_security_connectors::aws_sign_in::{
    AwsKeys, AwsSignIn, AwsSignInFailure, AwsSignInRequest, AwsSignInStep, AwsSignedIn,
};
use ou_security_connectors::settings::{merge_secrets, validate_settings};
use ou_security_connectors::testing::{answer, timed_out, FakeApi};
use ou_security_connectors::{
    CheckStatus, ConnectorError, ConnectorSettings, ConnectorTransport, FetchOptions, FetchPurpose,
    FetchResult, FetchWindow, HttpRequest, HttpResponse, Provider, SecurityEventConnector,
    TestOptions, TestResult,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use CheckStatus::{Fail, Pass, Skip};

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
const ROLE: &str = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub";
const SERVER_ARN: &str = "arn:aws:sts::210987654321:assumed-role/eks-pod/oneuptime";
const TIMEOUT: StdDuration = StdDuration::from_secs(30);

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn connection(config: Value, secrets: Value) -> ConnectorSettings {
    let mut config = object(config);
    config
        .entry("region")
        .or_insert_with(|| "eu-central-1".into());
    ConnectorSettings {
        provider: Provider::AwsSecurityHub,
        config,
        secrets: object(secrets),
        alerting_only: false,
        blocking: None,
    }
}

fn key_alone() -> ConnectorSettings {
    let config = json!({ "authMethod": "access-key", "accessKeyId": KEY_ID });
    connection(config, json!({ "secretAccessKey": SECRET }))
}

fn key_with_a_role() -> ConnectorSettings {
    let config = json!({ "accessKeyId": KEY_ID, "roleArn": ROLE });
    connection(config, json!({ "secretAccessKey": SECRET }))
}

fn server_alone() -> ConnectorSettings {
    connection(json!({ "authMethod": "server-identity" }), json!({}))
}

fn server_with_a_role() -> ConnectorSettings {
    let config = json!({ "authMethod": "server-identity", "roleArn": ROLE });
    connection(config, json!({}))
}

/// The keys of the sign-in number `number`.
fn keys(number: usize) -> AwsKeys {
    AwsKeys {
        access_key_id: format!("ASIASESSION{number:09}"),
        secret_access_key: format!("session-secret-{number}"),
        session_token: format!("session-token-{number}"),
    }
}

fn failure(step: AwsSignInStep) -> AwsSignInFailure {
    AwsSignInFailure {
        step,
        message: "AWS did not let it in.".to_owned(),
        remediation: "Change the trust policy.".to_owned(),
    }
}

/// Whom it was asked to sign in: the key, the role and the Region.
type Asked = (Option<String>, Option<String>, String);

/// A sign-in that gives new keys each time, or what it was told to.
#[derive(Debug, Default)]
struct FakeSignIn {
    /// What the next sign-ins fail with; those after them do not.
    failures: Mutex<VecDeque<AwsSignInFailure>>,
    /// Whether the keys of the first are an earlier sign-in's.
    is_kept: bool,
    /// Whether forgotten keys can be replaced.
    has_others: bool,
    never_answers: bool,
    asked: Mutex<Vec<Asked>>,
    forgotten: Mutex<Vec<String>>,
}

#[async_trait]
impl AwsSignIn for FakeSignIn {
    async fn sign_in(
        &self,
        request: &AwsSignInRequest<'_>,
    ) -> Result<AwsSignedIn, AwsSignInFailure> {
        let number = {
            let mut asked = self.asked.lock();
            asked.push((
                request.own_key.map(|key| key.access_key_id.clone()),
                request.role_arn.map(str::to_owned),
                request.region.to_owned(),
            ));
            asked.len()
        };
        if self.never_answers {
            std::future::pending::<()>().await;
        }
        if let Some(failure) = self.failures.lock().pop_front() {
            return Err(failure);
        }
        Ok(AwsSignedIn {
            keys: keys(number),
            is_kept: self.is_kept && number == 1,
        })
    }

    fn forget(&self, _request: &AwsSignInRequest<'_>, refused: &AwsKeys) -> bool {
        self.forgotten.lock().push(refused.access_key_id.clone());
        self.has_others
    }
}

fn hub(api: &Arc<FakeApi>, sign_in: &Arc<FakeSignIn>) -> AwsSecurityHubConnector {
    AwsSecurityHubConnector::new(api.clone()).signing_in_with(sign_in.clone())
}

async fn test(
    api: &Arc<FakeApi>,
    sign_in: &Arc<FakeSignIn>,
    settings: &ConnectorSettings,
) -> TestResult {
    let options = TestOptions {
        request_timeout: TIMEOUT,
        skip_availability: false,
    };
    hub(api, sign_in).test_connection(settings, &options).await
}

async fn poll(
    api: &Arc<FakeApi>,
    sign_in: &Arc<FakeSignIn>,
    settings: &ConnectorSettings,
) -> Result<FetchResult, ConnectorError> {
    let window = FetchWindow {
        start: Utc::now() - Duration::hours(1),
        end: Utc::now(),
    };
    let options = FetchOptions {
        max_requests: 20,
        max_events: 1000,
        request_timeout: TIMEOUT,
        sample_limit: 2,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 15,
    };
    hub(api, sign_in)
        .fetch_events(settings, window, &options)
        .await
}

fn nothing_found() -> HttpResponse {
    answer(200, &json!({ "Findings": [] }))
}

fn refused(status: u16, code: &str, message: &str) -> HttpResponse {
    answer(status, &json!({ "__type": code, "Message": message }))
}

/// Security Hub, that gives `answers` one after the other, and then nothing found.
fn endpoint(answers: Vec<HttpResponse>) -> Arc<FakeApi> {
    FakeApi::new(move |_, before| {
        Ok(answers
            .get(before)
            .cloned()
            .unwrap_or_else(|| nothing_found()))
    })
}

fn statuses(tested: &TestResult) -> Vec<CheckStatus> {
    tested.checks.iter().map(|check| check.status).collect()
}

fn names(tested: &TestResult) -> Vec<&str> {
    let named = tested.checks.iter().map(|check| check.name.as_str());
    named.collect()
}

/// The key `request` is signed with, and the token it carries.
fn signer(request: &HttpRequest) -> (String, String) {
    let signed = request.header_value("Authorization").unwrap_or_default();
    let key = signed
        .split_once("Credential=")
        .and_then(|(_, scope)| scope.split('/').next())
        .unwrap_or_default();
    let token = request.header_value("X-Amz-Security-Token");
    (key.to_owned(), token.unwrap_or_default().to_owned())
}

fn signer_of(number: usize) -> (String, String) {
    let keys = keys(number);
    (keys.access_key_id, keys.session_token)
}

#[tokio::test]
async fn findings_are_read_with_the_keys_of_the_sign_in() -> Outcome {
    let own = || Some(KEY_ID.to_owned());
    let role = || Some(ROLE.to_owned());
    let with_a_role = [
        "Authenticate with AWS",
        "Sign in to the IAM role",
        "Read findings",
        "Findings available to import",
    ];
    let without = [with_a_role[0], with_a_role[2], with_a_role[3]];
    let as_the_server = "this server's own AWS identity";
    for (settings, own_key, role_arn, steps, who) in [
        (
            key_with_a_role(),
            own(),
            role(),
            &with_a_role[..],
            "AWS accepted the access key.",
        ),
        (
            server_with_a_role(),
            None,
            role(),
            &with_a_role[..],
            as_the_server,
        ),
        (server_alone(), None, None, &without[..], as_the_server),
    ] {
        let sign_in = Arc::new(FakeSignIn::default());
        let api = endpoint(vec![answer(200, &json!({ "Findings": [{ "Id": "a" }] }))]);
        let tested = test(&api, &sign_in, &settings).await;
        assert_eq!(names(&tested), steps);
        assert!(
            !statuses(&tested).contains(&Fail),
            "{:?}",
            statuses(&tested)
        );
        assert!(
            tested.checks[0].message.contains(who),
            "{:?}",
            tested.checks[0]
        );
        if steps.len() == 4 {
            assert_eq!(tested.checks[1].message, format!("Signed in to {ROLE}."));
        }
        // Signed in to once, for all that is read.
        assert_eq!(
            *sign_in.asked.lock(),
            [(own_key, role_arn, "eu-central-1".to_owned())]
        );
        let requests = api.requests();
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert_eq!(signer(request), signer_of(1));
            assert_eq!(
                request.url,
                "https://securityhub.eu-central-1.amazonaws.com/findings"
            );
        }

        let api = endpoint(Vec::new());
        assert!(poll(&api, &sign_in, &settings).await?.complete);
        assert!(api.requests().iter().map(signer).eq([signer_of(2)]));
    }

    // An access key alone signs what is asked itself.
    let sign_in = Arc::new(FakeSignIn::default());
    let api = endpoint(Vec::new());
    assert_eq!(names(&test(&api, &sign_in, &key_alone()).await), without);
    poll(&api, &sign_in, &key_alone()).await?;
    let own = (KEY_ID.to_owned(), String::new());
    assert!(api.requests().iter().all(|request| signer(request) == own));
    assert!(sign_in.asked.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_sign_in_that_fails_says_at_which_step_and_what_to_change() -> Outcome {
    for (settings, step, expected, failed) in [
        (
            key_with_a_role(),
            AwsSignInStep::Identity,
            vec![Fail, Skip, Skip, Skip],
            "Authenticate with AWS",
        ),
        (
            server_with_a_role(),
            AwsSignInStep::Role,
            vec![Pass, Fail, Skip, Skip],
            "Sign in to the IAM role",
        ),
        (
            server_alone(),
            AwsSignInStep::Identity,
            vec![Fail, Skip, Skip],
            "Authenticate with AWS",
        ),
    ] {
        let sign_in = Arc::new(FakeSignIn {
            failures: Mutex::new(vec![failure(step), failure(step)].into()),
            ..FakeSignIn::default()
        });
        let api = endpoint(Vec::new());
        let tested = test(&api, &sign_in, &settings).await;
        assert_eq!(statuses(&tested), expected, "{failed}");
        let check = tested
            .checks
            .iter()
            .find(|check| check.status == Fail)
            .ok_or("nothing failed")?;
        assert_eq!(check.name, failed);
        assert_eq!(check.message, "AWS did not let it in.");
        assert_eq!(
            check.remediation.as_deref(),
            Some("Change the trust policy.")
        );

        // A poll's run is named after the same step, with the same advice.
        let error = poll(&api, &sign_in, &settings)
            .await
            .err()
            .ok_or("polled without keys")?;
        assert_eq!(error.message(), "AWS did not let it in.");
        let [check] = error.checks() else {
            return Err("one check".into());
        };
        assert_eq!((check.name.as_str(), check.status), (failed, Fail));
        assert!(check.remediation.is_some());
        assert!(api.requests().is_empty(), "asked without keys");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_sign_in_that_never_ends_is_given_up_on() -> Outcome {
    for (settings, expected, said) in [
        (
            server_with_a_role(),
            vec![Fail, Skip, Skip, Skip],
            "AWS did not answer while OneUptime signed in to the role.",
        ),
        (
            server_alone(),
            vec![Fail, Skip, Skip],
            "AWS did not answer while OneUptime signed in.",
        ),
    ] {
        let sign_in = Arc::new(FakeSignIn {
            never_answers: true,
            ..FakeSignIn::default()
        });
        let api = endpoint(Vec::new());
        let tested = test(&api, &sign_in, &settings).await;
        assert_eq!(statuses(&tested), expected, "{said}");
        assert_eq!(tested.checks[0].message, said);
        let remediation = tested.checks[0].remediation.as_deref().unwrap_or_default();
        assert!(
            remediation.contains("sts.us-east-1.amazonaws.com"),
            "{remediation}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn kept_keys_that_aws_refuses_are_replaced_once() -> Outcome {
    let expired = || {
        let words = "The security token included in the request is expired";
        refused(403, "ExpiredTokenException", words)
    };
    // Whoever ends the sessions of a role denies them everything.
    let revoked = || refused(403, "AccessDeniedException", "with an explicit deny");
    let sign_in = |is_kept: bool, has_others: bool| {
        Arc::new(FakeSignIn {
            is_kept,
            has_others,
            ..FakeSignIn::default()
        })
    };
    for refusal in [expired(), revoked()] {
        let kept = sign_in(true, true);
        let api = endpoint(vec![refusal.clone()]);
        let read = poll(&api, &kept, &server_with_a_role()).await?;
        assert!(read.complete);
        // The one that was refused was sent too.
        assert_eq!(read.request_count, 2);
        let signers: Vec<_> = api.requests().iter().map(signer).collect();
        assert_eq!(signers, [signer_of(1), signer_of(2)]);
        assert_eq!(*kept.forgotten.lock(), [keys(1).access_key_id]);

        // Refused again, it is so.
        let kept = sign_in(true, true);
        let api = endpoint(vec![refusal.clone(), refusal]);
        let error = poll(&api, &kept, &server_with_a_role()).await.err();
        assert_eq!(error.and_then(|error| error.status()), Some(403));
        assert_eq!(api.requests().len(), 2);
        assert_eq!(kept.asked.lock().len(), 2);
    }

    // Keys of this very sign-in, or that there are no others for, are not asked for again; nor is
    // a server whose clock is wrong helped by others.
    let late = "Signature expired: 20260912T120000Z is now earlier than 20260912T121000Z";
    let late = || refused(403, "InvalidSignatureException", late);
    for (sign_in, refusal, is_forgotten) in [
        (sign_in(false, true), expired(), false),
        (sign_in(true, false), expired(), true),
        (sign_in(true, true), late(), false),
    ] {
        let api = endpoint(vec![refusal]);
        assert!(poll(&api, &sign_in, &server_with_a_role()).await.is_err());
        assert_eq!(api.requests().len(), 1);
        assert_eq!(sign_in.asked.lock().len(), 1);
        assert_eq!(!sign_in.forgotten.lock().is_empty(), is_forgotten);
    }

    // One that cannot be replaced is refused for what Security Hub said of it.
    let kept = Arc::new(FakeSignIn {
        is_kept: true,
        has_others: true,
        ..FakeSignIn::default()
    });
    let api = {
        let kept = kept.clone();
        FakeApi::new(move |_, _| {
            let trust_policy_changed = failure(AwsSignInStep::Role);
            kept.failures.lock().push_back(trust_policy_changed);
            let words = "The security token included in the request is expired";
            Ok(refused(403, "ExpiredTokenException", words))
        })
    };
    let error = poll(&api, &kept, &server_with_a_role()).await.err();
    assert_eq!(
        error.and_then(|error| error.code().map(str::to_owned)),
        Some("ExpiredTokenException".to_owned())
    );
    assert_eq!(api.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_refused_read_says_whose_policy_to_change() -> Outcome {
    let denied = || {
        let words =
            format!("User: {SERVER_ARN} is not authorized to perform: securityhub:GetFindings");
        refused(403, "AccessDeniedException", &words)
    };
    let not_known = || {
        let words = "The security token included in the request is invalid.";
        refused(403, "UnrecognizedClientException", words)
    };
    let sign_in = Arc::new(FakeSignIn::default());
    for (settings, refusal, expected, says, remedy) in [
        (
            key_with_a_role(),
            denied(),
            vec![Pass, Pass, Fail, Skip],
            "is not allowed to call securityhub:GetFindings",
            "Allow securityhub:GetFindings for the IAM role: attach",
        ),
        (
            server_alone(),
            denied(),
            vec![Pass, Fail, Skip],
            "(HTTP 403, AccessDeniedException)",
            "Ask whoever runs this OneUptime to allow securityhub:GetFindings",
        ),
        // A session that AWS handed out just now is not taken in a Region the account has off.
        (
            server_with_a_role(),
            not_known(),
            vec![Pass, Pass, Fail, Skip],
            "may not be enabled for the role's account",
            "Check the Region",
        ),
        (
            server_alone(),
            not_known(),
            vec![Fail, Skip, Skip],
            "does not take this server's own credentials in this Region",
            "Check that the Region is one the server's AWS account has enabled",
        ),
    ] {
        let tested = test(&endpoint(vec![refusal]), &sign_in, &settings).await;
        assert_eq!(statuses(&tested), expected, "{says}");
        let failed = tested.checks.iter().find(|check| check.status == Fail);
        let failed = failed.ok_or("nothing failed")?;
        assert!(failed.message.contains(says), "{}", failed.message);
        let remediation = failed.remediation.as_deref().unwrap_or_default();
        assert!(remediation.contains(remedy), "{remediation}");
        // Whom AWS saw is the project's to know, unless it is the server.
        let is_the_server = settings.config.get("roleArn").is_none();
        if is_the_server {
            let printed = format!("{tested:?}");
            assert!(!printed.contains("210987654321"), "{printed}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_settings_go_with_the_way_a_connection_signs_in() -> Outcome {
    let nobody: Arc<dyn ConnectorTransport> = FakeApi::new(|_, _| Err(timed_out()));
    let with = |settings: ConnectorSettings, config: Value| ConnectorSettings {
        config: {
            let mut merged = settings.config.clone();
            merged.extend(object(config));
            merged
        },
        ..settings
    };
    let role = |arn: &str| with(server_alone(), json!({ "roleArn": arn }));
    let not_used = |title: &str| {
        format!("{title} is not used when authMethod is \"server-identity\": leave it out.")
    };
    let no_role = "IAM role ARN must be the ARN of an IAM role, such as arn:aws:iam::123456789012:role/OneUptimeSecurityHub.";
    for (given, refusal) in [
        (key_alone(), None),
        (key_with_a_role(), None),
        (server_alone(), None),
        (server_with_a_role(), None),
        // As a form sends what it did not ask for, and as Terraform sends what is not set.
        (
            ConnectorSettings {
                secrets: object(json!({ "secretAccessKey": "", "sessionToken": null })),
                ..with(server_alone(), json!({ "accessKeyId": "", "roleArn": null }))
            },
            None,
        ),
        (
            with(
                role("arn:aws-us-gov:iam::123456789012:role/audit/Reader"),
                json!({ "region": "us-gov-west-1" }),
            ),
            None,
        ),
        (
            connection(json!({}), json!({})),
            Some("Access key ID is required for AWS Security Hub.".to_owned()),
        ),
        (
            connection(json!({ "accessKeyId": KEY_ID }), json!({})),
            Some("Secret access key is required for AWS Security Hub.".to_owned()),
        ),
        (
            with(server_alone(), json!({ "authMethod": "instance-profile" })),
            Some("How OneUptime signs in must be one of: access-key, server-identity.".to_owned()),
        ),
        // Whoever gives a key takes it for used.
        (
            with(server_alone(), json!({ "accessKeyId": KEY_ID })),
            Some(not_used("Access key ID")),
        ),
        (
            ConnectorSettings {
                secrets: object(json!({ "secretAccessKey": SECRET })),
                ..server_alone()
            },
            Some(not_used("Secret access key")),
        ),
        (role("OneUptimeSecurityHub"), Some(no_role.to_owned())),
        (
            role("arn:aws:iam::123456789012:user/oneuptime"),
            Some(no_role.to_owned()),
        ),
        (
            role("https://sts.evil.example/role"),
            Some(no_role.to_owned()),
        ),
        (
            with(key_with_a_role(), json!({ "region": "cn-north-1" })),
            Some("IAM role ARN must be a role that can read the Region cn-north-1, whose roles start with arn:aws-cn: - AWS keeps its GovCloud (US) and China Regions apart from the others.".to_owned()),
        ),
    ] {
        let config = Value::Object(given.config.clone());
        let checked = validate_settings(given, &nobody).await;
        assert_eq!(checked.err(), refusal, "{config}");
    }
    assert!(signs_in_as_the_server(&server_alone()));
    assert!(!signs_in_as_the_server(&key_with_a_role()));
    // Another product's setting of the same name says nothing of AWS.
    let other = ConnectorSettings {
        provider: Provider::OktaSystemLog,
        ..server_alone()
    };
    assert!(!signs_in_as_the_server(&other));
    Ok(())
}

/// The key a connection had is not kept when it signs in as the server from now on, and has to be
/// entered when it signs in with one again.
#[test]
fn a_stored_key_goes_with_the_way_it_signed_in() {
    let aws = Provider::AwsSecurityHub.definition();
    let stored = object(json!({ "secretAccessKey": SECRET }));
    let none = Map::new();
    let merged = |settings: ConnectorSettings, stored: &Map<String, Value>| {
        merge_secrets(aws, &settings.config, stored, &none)
    };
    assert_eq!(merged(server_alone(), &stored), Ok(none.clone()));
    assert_eq!(merged(key_with_a_role(), &stored), Ok(stored.clone()));
    assert_eq!(merged(key_alone(), &none), Ok(none.clone()));
    // One that is given is refused by the check after it, not dropped in silence.
    assert_eq!(
        merge_secrets(aws, &server_alone().config, &none, &stored),
        Ok(stored)
    );
}
