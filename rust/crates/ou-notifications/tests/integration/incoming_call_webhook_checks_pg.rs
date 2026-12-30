//! Who may tell OneUptime that somebody calls a project's number (#16834), through the app's
//! routes against a real PostgreSQL: the provider of the configuration that number was set up
//! with, by that configuration's own secret. The server's own account and secrets, which on
//! OneUptime Cloud serve every project, take no part in it, nor does another provider's
//! signature, nor a genuine one on a body that was changed.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hmac::{Hmac, Mac as _};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_store::GLOBAL_CONFIG_ID;
use ou_notifications::router::{AltProviderCallbackSecrets, NotificationRouterState};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::provider_webhooks::{
    posts_forms, telnyx_public_key, vonage_authorization, PostTo, Webhook, PUBLIC_BASE,
};
use crate::router_support::{router, BoxError, Reply};

type TestResult = Result<(), BoxError>;

const PROVIDERS: [&str; 5] = ["Twilio", "Telnyx", "Vonage", "Plivo", "SipVoiceGateway"];
const PROJECT_SECRET: &str = "the-project-s-own-secret";
const SERVER_SECRET: &str = "the-server-s-own-secret";
const NUMBER: &str = "+14155550100";

/// The webhook `provider` posts about somebody calling `number`, signed with `secret`.
fn new_call(provider: &str, secret: &str, number: &str) -> Result<Webhook, String> {
    let (to, from) = if posts_forms(provider) {
        ("To", "From")
    } else {
        ("to", "from")
    };
    let fields = [(to, number), (from, "+14155559999")];
    Webhook::by(provider, secret, "/incoming-call/voice", &fields)
}

/// A project whose policy answers [`NUMBER`], in an app whose server has an account, and
/// secrets, with every provider.
struct Project {
    pool: PgPool,
    app: Router,
    id: Uuid,
    policy: Uuid,
}

impl Project {
    async fn new() -> Result<Option<(ou_testkit::TestPgDatabase, Self)>, BoxError> {
        Self::at(PUBLIC_BASE).await
    }

    /// The same, in an app that is reached at `address`.
    async fn at(address: &str) -> Result<Option<(ou_testkit::TestPgDatabase, Self)>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let (id, policy) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Hotline', $2, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(id.to_string())
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicy" ("_id", "projectId", "name", "slug", "isEnabled", "routingPhoneNumber", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Hotline', $3, TRUE, $4, NOW(), NOW(), 1)"#,
        )
        .bind(policy)
        .bind(id)
        .bind(policy.to_string())
        .bind(NUMBER)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber", "createdAt", "updatedAt", "version")
               VALUES ($1, 'AC_SERVER', $2, '+15550009999', NOW(), NOW(), 1)
               ON CONFLICT ("_id") DO UPDATE SET
                   "twilioAccountSID" = EXCLUDED."twilioAccountSID",
                   "twilioAuthToken" = EXCLUDED."twilioAuthToken",
                   "twilioPrimaryPhoneNumber" = EXCLUDED."twilioPrimaryPhoneNumber""#,
        )
        .bind(Uuid::try_parse(GLOBAL_CONFIG_ID)?)
        .bind(SERVER_SECRET)
        .execute(&pool)
        .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let state = NotificationRouterState {
            twilio_public_base_url: address.to_owned(),
            alt_callback_secrets: AltProviderCallbackSecrets {
                telnyx_public_keys: vec![telnyx_public_key(SERVER_SECRET)?],
                vonage_signature_secrets: vec![SERVER_SECRET.to_owned()],
                plivo_auth_tokens: vec![SERVER_SECRET.to_owned()],
                sip_gateway_secrets: vec![SERVER_SECRET.to_owned()],
                ..AltProviderCallbackSecrets::default()
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, None);
        Ok(Some((
            database,
            Self {
                app: router(state),
                pool,
                id,
                policy,
            },
        )))
    }

    /// A configuration of `provider` with the project's own secret, used for calls and SMS.
    async fn config(&self, provider: &str) -> Result<Uuid, BoxError> {
        let secrets = json!({
            "signatureSecret": PROJECT_SECRET,
            "authToken": PROJECT_SECRET,
            "sharedSecret": PROJECT_SECRET,
        });
        self.config_with(provider, Some(PROJECT_SECRET), &secrets)
            .await
    }

    async fn config_with(
        &self,
        provider: &str,
        twilio_token: Option<&str>,
        secrets: &Value,
    ) -> Result<Uuid, BoxError> {
        let id = Uuid::new_v4();
        let settings = twilio_token
            .map(telnyx_public_key)
            .transpose()?
            .map_or(json!({}), |key| json!({ "publicKey": key }));
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig" (
                   "_id", "projectId", "name", "slug", "providerType", "usedFor", "twilioAuthToken",
                   "providerConfig", "providerSecrets", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Provider', $3, $4, 'Calls and SMS', $5, $6, $7, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(id.to_string())
        .bind(provider)
        .bind(twilio_token)
        .bind(settings)
        .bind(secrets.to_string())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Sets the number up with the configuration `of_number`, in a row of its own, and the policy
    /// with `of_policy`. Without the first the number is in the policy's own columns alone, as
    /// before policies had more than one.
    async fn set_up_with(
        &self,
        of_number: Option<Uuid>,
        of_policy: Option<Uuid>,
    ) -> Result<(), BoxError> {
        sqlx::query(r#"DELETE FROM "IncomingCallPolicyPhoneNumber""#)
            .execute(&self.pool)
            .await?;
        if let Some(config) = of_number {
            sqlx::query(
                r#"INSERT INTO "IncomingCallPolicyPhoneNumber" ("_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId", "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, $5, 'PN-1', NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(self.id)
            .bind(self.policy)
            .bind(config)
            .bind(NUMBER)
            .execute(&self.pool)
            .await?;
        }
        sqlx::query(r#"UPDATE "IncomingCallPolicy" SET "projectCallSMSConfigId" = $1"#)
            .bind(of_policy)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// How many calls were taken.
    async fn calls(&self) -> Result<i64, BoxError> {
        Ok(
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncomingCallLog""#)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// A call that rings `item`'s responder: its log, and that attempt.
    async fn ringing_call(&self) -> Result<(Uuid, Uuid), BoxError> {
        let (log, item) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "IncomingCallLog" (
                   "_id", "projectId", "incomingCallPolicyId", "callerPhoneNumber", "routingPhoneNumber",
                   "callProviderCallId", "status", "currentEscalationRuleOrder", "repeatCount",
                   "startedAt", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, '+14155559999', $4, 'call-1', 'Ringing', 1, 0, NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(log)
        .bind(self.id)
        .bind(self.policy)
        .bind(NUMBER)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncomingCallLogItem" (
                   "_id", "projectId", "incomingCallLogId", "userPhoneNumber", "status", "isAnswered",
                   "startedAt", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, '+14155550101', 'Ringing', FALSE, NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(item)
        .bind(self.id)
        .bind(log)
        .execute(&self.pool)
        .await?;
        Ok((log, item))
    }

    async fn attempt_status(&self, item: Uuid) -> Result<String, BoxError> {
        Ok(
            sqlx::query_scalar(r#"SELECT "status" FROM "IncomingCallLogItem" WHERE "_id" = $1"#)
                .bind(item)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

fn answered(reply: &Reply) -> (StatusCode, String) {
    (reply.status, reply.text())
}

fn refused(status: StatusCode, sentence: &str) -> (StatusCode, String) {
    (status, sentence.to_owned())
}

#[tokio::test]
async fn a_call_is_taken_from_the_provider_and_the_account_of_the_number_alone() -> TestResult {
    let Some((_database, project)) = Project::new().await? else {
        return Ok(());
    };
    for provider in PROVIDERS {
        let config = project.config(provider).await?;
        project.set_up_with(Some(config), None).await?;
        let calls = project.calls().await?;

        // The server's own account, and every other provider, with the very same secret.
        let mut others = vec![new_call(provider, SERVER_SECRET, NUMBER)?];
        for other in PROVIDERS.into_iter().filter(|other| *other != provider) {
            others.push(new_call(other, PROJECT_SECRET, NUMBER)?);
            others.push(new_call(other, SERVER_SECRET, NUMBER)?);
        }
        // Not signed, and signed for a call from somebody else.
        let mut unsigned = new_call(provider, PROJECT_SECRET, NUMBER)?;
        unsigned.signed.clear();
        others.push(unsigned);
        let mut changed = new_call(provider, PROJECT_SECRET, NUMBER)?;
        changed.body = changed.body.replace("4155559999", "4155550666");
        others.push(changed);
        for webhook in others {
            let reply = webhook.post_to(&project.app).await?;
            assert_eq!(
                answered(&reply),
                refused(StatusCode::FORBIDDEN, "Forbidden"),
                "{provider}: {:?} {}",
                webhook.signed,
                webhook.body
            );
        }
        assert_eq!(project.calls().await?, calls, "{provider}");

        let genuine = new_call(provider, PROJECT_SECRET, NUMBER)?;
        let reply = genuine.post_to(&project.app).await?;
        assert_eq!(reply.status, StatusCode::OK, "{provider}: {}", reply.text());
        assert_eq!(project.calls().await?, calls + 1, "{provider}");
    }
    Ok(())
}

/// Twilio signs an address that has a port with it or without it, and the values of a parameter
/// that it posts twice each once and in order.
#[tokio::test]
async fn a_call_to_an_address_with_a_port_is_taken_however_twilio_signs_it() -> TestResult {
    let Some((_database, project)) = Project::at("https://oneuptime.example.com:8443").await?
    else {
        return Ok(());
    };
    let config = project.config("Twilio").await?;
    project.set_up_with(Some(config), None).await?;
    let mut calls = 0;
    for (call, host, is_taken) in [
        ("CA1", "oneuptime.example.com:8443", true),
        ("CA2", "oneuptime.example.com", true),
        ("CA3", "oneuptime.example.com:3002", false),
        ("CA4", "another.example.com:8443", false),
    ] {
        let posted = [
            ("AccountSid", "AC1"),
            ("To", NUMBER),
            ("From", "+14155559999"),
            ("CallSid", call),
            ("ForwardedFrom", "+14155550188"),
            ("ForwardedFrom", "+14155550177"),
            ("ForwardedFrom", "+14155550188"),
        ];
        let signed = format!(
            "https://{host}/notification/incoming-call/voiceAccountSidAC1CallSid{call}\
             ForwardedFrom+14155550177ForwardedFrom+14155550188From+14155559999To{NUMBER}"
        );
        let mut signature = Hmac::<Sha1>::new_from_slice(PROJECT_SECRET.as_bytes())?;
        signature.update(signed.as_bytes());
        let signature = STANDARD.encode(signature.finalize().into_bytes());
        let webhook = Webhook {
            signed: vec![("x-twilio-signature", signature)],
            ..Webhook::by("Twilio", PROJECT_SECRET, "/incoming-call/voice", &posted)?
        };
        let reply = webhook.post_to(&project.app).await?;
        let answer = if is_taken {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(reply.status, answer, "{host}: {}", reply.text());
        calls += i64::from(is_taken);
        assert_eq!(project.calls().await?, calls, "{host}");
    }
    Ok(())
}

#[tokio::test]
async fn a_vonage_webhook_that_does_not_vouch_for_its_body_is_refused() -> TestResult {
    let Some((_database, project)) = Project::new().await? else {
        return Ok(());
    };
    let config = project.config("Vonage").await?;
    project.set_up_with(Some(config), None).await?;
    let genuine = new_call("Vonage", PROJECT_SECRET, NUMBER)?;
    let hash = hex::encode(Sha256::digest(&genuine.body));
    let of_another = hex::encode(Sha256::digest("{}"));
    for claims in [
        json!({ "iss": "Vonage" }),
        json!({ "payload_hash": of_another }),
        json!({ "payload_hash": &hash[1..] }),
        json!({ "payload_hash": null }),
        json!({ "payload_hash": { "sha256": hash } }),
    ] {
        let webhook = Webhook {
            signed: vec![(
                "authorization",
                vonage_authorization(&claims, PROJECT_SECRET),
            )],
            ..new_call("Vonage", PROJECT_SECRET, NUMBER)?
        };
        let reply = webhook.post_to(&project.app).await?;
        assert_eq!(
            answered(&reply),
            refused(StatusCode::FORBIDDEN, "Forbidden"),
            "{claims}"
        );
    }
    assert_eq!(project.calls().await?, 0);
    assert_eq!(genuine.post_to(&project.app).await?.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn the_configuration_of_the_number_comes_before_the_policy_s() -> TestResult {
    let Some((_database, project)) = Project::new().await? else {
        return Ok(());
    };
    let of_number = project.config("Vonage").await?;
    let of_policy = project.config("Twilio").await?;
    let answers = async |of_number, of_policy| -> Result<Vec<StatusCode>, BoxError> {
        project.set_up_with(of_number, of_policy).await?;
        let mut answers = Vec::new();
        for provider in ["Vonage", "Twilio"] {
            let webhook = new_call(provider, PROJECT_SECRET, NUMBER)?;
            answers.push(webhook.post_to(&project.app).await?.status);
        }
        Ok(answers)
    };
    assert_eq!(
        answers(Some(of_number), Some(of_policy)).await?,
        [StatusCode::OK, StatusCode::FORBIDDEN]
    );
    assert_eq!(
        answers(None, Some(of_policy)).await?,
        [StatusCode::FORBIDDEN, StatusCode::OK]
    );
    Ok(())
}

/// Node's sentences for a number whose configuration cannot be used (`API/IncomingCall.ts`),
/// before any signature is looked at.
#[tokio::test]
async fn a_number_without_a_usable_configuration_takes_no_calls() -> TestResult {
    let Some((_database, project)) = Project::new().await? else {
        return Ok(());
    };
    let (log, item) = project.ringing_call().await?;
    let dialled = format!("/incoming-call/dial-status/{log}/{item}");
    let both = async |provider: &str| -> Result<[(StatusCode, String); 2], BoxError> {
        let result = [("DialCallStatus", "completed"), ("status", "answered")];
        let result = Webhook::by(provider, PROJECT_SECRET, &dialled, &result)?;
        let call = new_call(provider, PROJECT_SECRET, NUMBER)?;
        Ok([
            answered(&call.post_to(&project.app).await?),
            answered(&result.post_to(&project.app).await?),
        ])
    };

    let not_named = [
        refused(StatusCode::BAD_REQUEST, "Policy not configured correctly"),
        refused(StatusCode::BAD_REQUEST, "Configuration error"),
    ];
    assert_eq!(both("Twilio").await?, not_named);
    let config = project.config("Twilio").await?;
    project.set_up_with(Some(config), Some(config)).await?;
    sqlx::query(r#"DELETE FROM "ProjectCallSMSConfig""#)
        .execute(&project.pool)
        .await?;
    assert_eq!(both("Twilio").await?, not_named, "deleted");

    let not_found = [
        refused(StatusCode::BAD_REQUEST, "Twilio configuration not found"),
        refused(StatusCode::BAD_REQUEST, "Configuration error"),
    ];
    for provider in PROVIDERS {
        let config = project.config(provider).await?;
        project.set_up_with(None, Some(config)).await?;
        sqlx::query(r#"UPDATE "ProjectCallSMSConfig" SET "usedFor" = 'SMS only'"#)
            .execute(&project.pool)
            .await?;
        assert_eq!(both(provider).await?, not_found, "{provider} for SMS only");
    }
    // A provider whose calls do not come to OneUptime.
    for provider in ["AmazonSns", "Sinch"] {
        let config = project.config(provider).await?;
        project.set_up_with(Some(config), None).await?;
        assert_eq!(both("Twilio").await?, not_found, "{provider}");
    }

    // One without the secret its provider's webhooks are checked with cannot check them.
    for provider in PROVIDERS {
        let config = project.config_with(provider, None, &json!({})).await?;
        project.set_up_with(Some(config), None).await?;
        assert_eq!(
            both(provider).await?,
            [
                refused(StatusCode::FORBIDDEN, "Forbidden"),
                refused(StatusCode::FORBIDDEN, "Forbidden"),
            ],
            "{provider}"
        );
    }
    assert_eq!(project.calls().await?, 1);
    assert_eq!(project.attempt_status(item).await?, "Ringing");
    Ok(())
}

/// What became of a dialled responder moves the call on, so it is checked just as strictly.
#[tokio::test]
async fn a_dialled_call_is_reported_by_the_provider_of_the_number_alone() -> TestResult {
    let Some((_database, project)) = Project::new().await? else {
        return Ok(());
    };
    for provider in PROVIDERS {
        let config = project.config(provider).await?;
        project.set_up_with(Some(config), None).await?;
        let (log, item) = project.ringing_call().await?;
        let path = format!("/incoming-call/dial-status/{log}/{item}");
        let report = |by: &str, secret: &str| {
            // Each in the words it uses.
            let fields: &[(&'static str, &str)] = match by {
                "Twilio" | "Telnyx" => &[("DialCallStatus", "completed")],
                "Plivo" => &[("DialStatus", "completed")],
                _ => &[("status", "answered")],
            };
            Webhook::by(by, secret, &path, fields)
        };
        for other in PROVIDERS {
            let secret = if other == provider {
                SERVER_SECRET
            } else {
                PROJECT_SECRET
            };
            let reply = report(other, secret)?.post_to(&project.app).await?;
            assert_eq!(
                answered(&reply),
                refused(StatusCode::FORBIDDEN, "Forbidden"),
                "{other}'s report of {provider}'s call"
            );
        }
        assert_eq!(project.attempt_status(item).await?, "Ringing", "{provider}");

        let genuine = report(provider, PROJECT_SECRET)?;
        let reply = genuine.post_to(&project.app).await?;
        assert_eq!(reply.status, StatusCode::OK, "{provider}: {}", reply.text());
        assert_eq!(
            project.attempt_status(item).await?,
            "Connected",
            "{provider}"
        );
    }
    Ok(())
}
