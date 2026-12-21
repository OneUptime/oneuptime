//! Live PostgreSQL + mock-HTTP integration tests covering `evidence/product_readback.rs`
//! (Okta, Microsoft Entra ID, Google Workspace, CrowdStrike Falcon, Microsoft Defender XDR)
//! and `evidence/aws_iam.rs` (5-step `CloudConnection` / `CloudAccount` / STS selection).

use super::{
    build_service, ok_json, seed_project_with_statuses, status_json, ScriptedTransport, TEST_SECRET,
};
use crate::common::TestResult;
use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_crypto::encrypt;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::cloud_savings::aws::{external_id_for_project, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::security_case_step_checks::evidence::aws_iam::read_aws_account_changes;
use ou_domain_platform::security_case_step_checks::evidence::product_readback::{
    read_account_changes_state, read_account_credentials_state, read_account_mfa_state,
    read_host_containment, read_user_containment,
};
use ou_domain_platform::security_case_step_checks::helpers::{
    AccountChange, AccountChangeKind, AccountChangeProvider, AccountChangeSubject,
};
use ou_domain_platform::security_case_step_checks::types::{
    AccountChangeState, AccountChangeUnknownReason, ProductContainment, ProductContainmentHow,
};
use ou_security_connectors::ConnectorTransport;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

fn test_google_service_account_json() -> TestResult<String> {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'_> = pair.as_der()?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    Ok(json!({
        "type": "service_account",
        "client_email": "sec-check@acme.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

async fn insert_event_conn(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    provider: &str,
    config: Value,
    secrets_encrypted: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "config", "secrets",
               "alertingOnly", "isEnabled", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(provider)
    .bind(config)
    .bind(secrets_encrypted)
    .execute(pool)
    .await?;
    Ok(id)
}

fn make_change(
    provider: AccountChangeProvider,
    kind: AccountChangeKind,
    account: &str,
    account_id: &str,
    object_id: &str,
    object_name: &str,
) -> AccountChange {
    AccountChange {
        provider,
        kind,
        subject: AccountChangeSubject::Account,
        account: account.to_string(),
        account_id: account_id.to_string(),
        object_id: object_id.to_string(),
        object_name: object_name.to_string(),
        detail_id: String::new(),
        owner_type: String::new(),
        cloud_account_id: String::new(),
        cloud_connection_id: String::new(),
        policy_documents: Vec::new(),
        policy_document_events: Vec::new(),
        event_name: "TestEvent".to_string(),
        event_uid: "uid-1".to_string(),
        time: "2026-04-10T10:00:00Z".to_string(),
    }
}

#[tokio::test]
async fn product_readback_covers_containment_credentials_and_mfa_across_all_providers() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let since = now - Duration::minutes(30);
    let changed_at = (now - Duration::minutes(10)).to_rfc3339();
    let gw_sa_json = test_google_service_account_json()?;

    // Seed Okta (valid + malformed secrets row), Entra ID, Google Workspace,
    // CrowdStrike Falcon, and Microsoft Defender XDR connections.
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Okta Good",
        "okta",
        json!({ "orgUrl": "https://acme.okta.com" }),
        &encrypt(&json!({ "apiToken": "tok-okta" }).to_string(), TEST_SECRET),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Okta Malformed",
        "okta",
        json!({ "orgUrl": "https://bad.okta.com" }),
        &encrypt("not-a-json-object", TEST_SECRET),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Entra Prod",
        "microsoft-entra-id",
        json!({ "tenantId": "tid-1", "clientId": "cid-1", "cloud": "public" }),
        &encrypt(
            &json!({ "clientSecret": "sec-entra" }).to_string(),
            TEST_SECRET,
        ),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Google Prod",
        "google-workspace",
        json!({ "adminEmail": "admin@acme.com" }),
        &encrypt(
            &json!({ "serviceAccountJson": gw_sa_json }).to_string(),
            TEST_SECRET,
        ),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "CrowdStrike",
        "crowdstrike-falcon",
        json!({ "cloud": "us-1", "clientId": "cs-cid" }),
        &encrypt(
            &json!({ "clientSecret": "cs-sec" }).to_string(),
            TEST_SECRET,
        ),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Defender",
        "microsoft-defender-xdr",
        json!({ "tenantId": "tid-1", "clientId": "def-cid", "cloud": "public" }),
        &encrypt(
            &json!({ "clientSecret": "def-sec" }).to_string(),
            TEST_SECRET,
        ),
    )
    .await?;

    let changed_at_clone = changed_at.clone();
    let transport = ScriptedTransport::new(move |req| {
        let u = &req.url;
        if u.contains("acme.okta.com/api/v1/users/alice") {
            ok_json(json!({
                "id": "00u-a",
                "status": "SUSPENDED",
                "statusChanged": changed_at_clone,
                "passwordChanged": changed_at_clone,
                "profile": { "login": "alice@acme.com" }
            }))
        } else if u.contains("acme.okta.com/api/v1/users/erruser") {
            status_json(500, json!({ "errorSummary": "okta down" }))
        } else if u.contains("acme.okta.com/api/v1/logs") {
            ok_json(json!([{ "published": changed_at_clone }]))
        } else if u.contains("acme.okta.com/api/v1/users/00u-a/factors") {
            ok_json(
                json!([{ "id": "f1", "status": "ACTIVE", "factorType": "token:software:totp" }]),
            )
        } else if u.contains("login.microsoftonline.com") {
            ok_json(json!({ "access_token": "ms-tok" }))
        } else if u.contains("graph.microsoft.com/v1.0/users/alice") && u.contains("signInSessions")
        {
            ok_json(json!({
                "lastPasswordChangeDateTime": changed_at_clone,
                "signInSessionsValidFromDateTime": changed_at_clone
            }))
        } else if u.contains("graph.microsoft.com/v1.0/users/alice") {
            ok_json(json!({
                "id": "entra-u1",
                "userPrincipalName": "alice@acme.com",
                "accountEnabled": false
            }))
        } else if u.contains("graph.microsoft.com/v1.0/users/entra-u1/authentication/methods") {
            ok_json(json!({
                "value": [{
                    "@odata.type": "#microsoft.graph.microsoftAuthenticatorAuthenticationMethod",
                    "id": "m1",
                    "displayName": "Phone"
                }]
            }))
        } else if u.contains("graph.microsoft.com/v1.0/users/entra-u1") {
            ok_json(json!({
                "lastPasswordChangeDateTime": changed_at_clone,
                "signInSessionsValidFromDateTime": changed_at_clone
            }))
        } else if u.contains("graph.microsoft.com/v1.0/users/erruser") {
            status_json(500, json!({ "error": { "message": "graph down" } }))
        } else if u.contains("oauth2.googleapis.com/token") {
            ok_json(json!({ "access_token": "gw-tok" }))
        } else if u.contains("directory/v1/users/alice") {
            ok_json(json!({
                "id": "gw-1",
                "primaryEmail": "alice@acme.com",
                "suspended": true,
                "isEnrolledIn2Sv": true
            }))
        } else if u.contains("directory/v1/users/erruser") {
            status_json(500, json!({ "error": { "message": "gw down" } }))
        } else if u.contains("crowdstrike.com/oauth2/token") {
            ok_json(json!({ "access_token": "cs-tok" }))
        } else if u.contains("/devices/queries/devices/v1") {
            ok_json(json!({ "resources": ["dev-1"] }))
        } else if u.contains("/devices/entities/devices/v2") {
            ok_json(json!({
                "resources": [{ "device_id": "dev-1", "status": "containment_pending" }]
            }))
        } else if u.contains("/api/machines?") {
            ok_json(json!({
                "value": [{ "id": "m-1", "computerDnsName": "web-01.acme.local" }]
            }))
        } else if u.contains("/api/machineactions?") {
            ok_json(json!({
                "value": [{
                    "id": "act-1",
                    "type": "Isolate",
                    "status": "Succeeded",
                    "creationDateTimeUtc": changed_at_clone
                }]
            }))
        } else {
            status_json(404, json!({}))
        }
    });

    let t: Arc<dyn ConnectorTransport> = transport;

    // 1. User containment across Okta (valid + malformed), Entra ID, Google Workspace
    let user_c = read_user_containment(
        &service,
        Arc::clone(&t),
        seeded.project_id,
        "alice@acme.com",
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(user_c.answers.len(), 4);
    assert!(user_c.answers.iter().any(|a| a.error.is_some()));
    assert!(user_c.answers.iter().any(|a| {
        a.provider == "Microsoft Entra ID"
            && a.reading.as_ref().is_some_and(|r| {
                r.containment == ProductContainment::Contained
                    && r.how == Some(ProductContainmentHow::Disabled)
            })
    }));
    assert!(user_c.answers.iter().any(|a| {
        a.provider == "Google Workspace"
            && a.reading
                .as_ref()
                .is_some_and(|r| r.containment == ProductContainment::Contained)
    }));

    // User containment error paths across all 3 providers
    let user_err = read_user_containment(&service, Arc::clone(&t), seeded.project_id, "erruser")
        .await
        .map_err(|e| e.to_string())?;
    assert!(user_err.answers.iter().all(|a| a.error.is_some()));

    // 2. Host containment across CrowdStrike (Pending) and Defender (Isolated)
    let host_c = read_host_containment(&service, Arc::clone(&t), seeded.project_id, "web-01")
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(host_c.answers.len(), 2);
    assert!(host_c.answers.iter().any(|a| {
        a.provider == "CrowdStrike Falcon"
            && a.reading
                .as_ref()
                .is_some_and(|r| r.containment == ProductContainment::Pending)
    }));
    assert!(host_c.answers.iter().any(|a| {
        a.provider == "Microsoft Defender"
            && a.reading.as_ref().is_some_and(|r| {
                r.containment == ProductContainment::Contained
                    && r.how == Some(ProductContainmentHow::Isolated)
            })
    }));

    // 3. Account credentials & MFA across Okta (valid + malformed), Entra, Google + error paths
    let creds = read_account_credentials_state(
        &service,
        Arc::clone(&t),
        seeded.project_id,
        "alice@acme.com",
        since,
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(creds.answers.len(), 4);
    assert!(creds
        .answers
        .iter()
        .any(|a| a.provider == "Microsoft Entra ID" && a.facts.is_some()));

    let creds_err = read_account_credentials_state(
        &service,
        Arc::clone(&t),
        seeded.project_id,
        "erruser",
        since,
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(creds_err.answers.iter().all(|a| a.error.is_some()));

    let mfa = read_account_mfa_state(
        &service,
        Arc::clone(&t),
        seeded.project_id,
        "alice@acme.com",
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(mfa.answers.len(), 4);
    assert!(mfa.answers.iter().any(|a| a.provider == "Google Workspace"
        && a.facts.as_ref().is_some_and(|f| f.has_mfa == Some(true))));

    let mfa_err = read_account_mfa_state(&service, Arc::clone(&t), seeded.project_id, "erruser")
        .await
        .map_err(|e| e.to_string())?;
    assert!(mfa_err.answers.iter().all(|a| a.error.is_some()));
    Ok(())
}

#[tokio::test]
async fn product_readback_account_changes_covers_okta_entra_and_google_workspace() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let gw_sa_json = test_google_service_account_json()?;

    // Two Okta connections (tests state_weight precedence: StillThere beats Undone) + malformed row.
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Okta Primary",
        "okta",
        json!({ "orgUrl": "https://primary.okta.com" }),
        &encrypt(&json!({ "apiToken": "tok-1" }).to_string(), TEST_SECRET),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Okta Secondary",
        "okta",
        json!({ "orgUrl": "https://secondary.okta.com" }),
        &encrypt(&json!({ "apiToken": "tok-2" }).to_string(), TEST_SECRET),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Okta Broken",
        "okta",
        json!({ "orgUrl": "https://broken.okta.com" }),
        &encrypt("bad-secrets", TEST_SECRET),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Entra",
        "microsoft-entra-id",
        json!({ "tenantId": "tid-1", "clientId": "cid-1", "cloud": "" }),
        &encrypt(
            &json!({ "clientSecret": "sec-entra" }).to_string(),
            TEST_SECRET,
        ),
    )
    .await?;
    insert_event_conn(
        &pool,
        seeded.project_id,
        "Google",
        "google-workspace",
        json!({ "adminEmail": "admin@acme.com" }),
        &encrypt(
            &json!({ "serviceAccountJson": gw_sa_json }).to_string(),
            TEST_SECRET,
        ),
    )
    .await?;

    let transport = ScriptedTransport::new(|req| {
        let u = &req.url;
        // ---- Okta ----
        if u.contains("primary.okta.com/api/v1/users/active-u") {
            ok_json(
                json!({ "id": "u-act", "status": "ACTIVE", "profile": { "login": "active-u" } }),
            )
        } else if u.contains("secondary.okta.com/api/v1/users/active-u") {
            ok_json(
                json!({ "id": "u-act2", "status": "DEPROVISIONED", "profile": { "login": "active-u" } }),
            )
        } else if u.contains("primary.okta.com/api/v1/users/deprov-u") {
            ok_json(
                json!({ "id": "u-dep", "status": "DEPROVISIONED", "profile": { "login": "deprov-u" } }),
            )
        } else if u.contains("okta.com/api/v1/users/u-act/groups") {
            ok_json(json!([{ "id": "g1", "profile": { "name": "Admins" } }]))
        } else if u.contains("okta.com/api/v1/users/u-act/roles") {
            ok_json(json!([{ "id": "r1", "label": "Super Admin", "type": "SUPER_ADMIN" }]))
        } else if u.contains("okta.com/api/v1/users/u-dep/roles") {
            ok_json(json!([]))
        } else if u.contains("okta.com/api/v1/users/u-act/factors") {
            ok_json(
                json!([{ "id": "f1", "status": "ACTIVE", "factorType": "token:software:totp" }]),
            )
        } else if u.contains("okta.com/api/v1/users/u-dep/factors") {
            ok_json(json!([]))
        } else if u.contains("okta.com/api/v1/apps/app-1/users/u-act") {
            ok_json(json!({ "id": "u-act" }))
        } else if u.contains("okta.com/api/v1/api-tokens/tok-1") {
            ok_json(json!({ "id": "tok-1" }))
        }
        // ---- Entra ID ----
        else if u.contains("login.microsoftonline.com") {
            ok_json(json!({ "access_token": "ms-tok" }))
        } else if u.contains("/v1.0/applications/app-present") {
            ok_json(json!({
                "id": "app-present",
                "passwordCredentials": [{ "keyId": "key-1" }],
                "keyCredentials": []
            }))
        } else if u.contains("/v1.0/servicePrincipals/sp-empty") {
            ok_json(json!({ "id": "sp-empty", "passwordCredentials": [], "keyCredentials": [] }))
        } else if u.contains("/v1.0/users/entra-id-1?") {
            ok_json(
                json!({ "id": "entra-id-1", "userPrincipalName": "alice@acme.com", "accountEnabled": true }),
            )
        } else if u.contains("/v1.0/users/entra-disabled?") {
            ok_json(
                json!({ "id": "entra-disabled", "userPrincipalName": "dis@acme.com", "accountEnabled": false }),
            )
        } else if u.contains("/users/entra-id-1/memberOf/microsoft.graph.directoryRole") {
            ok_json(json!({
                "value": [{ "id": "dir-1", "roleTemplateId": "tmpl-1", "displayName": "Global Administrator" }]
            }))
        } else if u.contains("/users/entra-id-1/memberOf/microsoft.graph.group") {
            ok_json(json!({ "value": [{ "id": "grp-1", "displayName": "SecAdmins" }] }))
        } else if u.contains("/users/entra-id-1/appRoleAssignments") {
            ok_json(json!({
                "value": [{ "id": "a1", "resourceId": "res-1", "appRoleId": "role-1", "resourceDisplayName": "Graph" }]
            }))
        } else if u.contains("/users/entra-id-1/authentication/methods") {
            ok_json(json!({
                "value": [{
                    "@odata.type": "#microsoft.graph.microsoftAuthenticatorAuthenticationMethod",
                    "id": "m1",
                    "displayName": "Authenticator",
                    "createdDateTime": "2026-04-10T10:02:00Z"
                }]
            }))
        } else if u.contains("/users/entra-disabled/authentication/methods") {
            ok_json(json!({
                "value": [{
                    "@odata.type": "#microsoft.graph.phoneAuthenticationMethod",
                    "id": "m2",
                    "displayName": "Phone"
                }]
            }))
        }
        // ---- Google Workspace ----
        else if u.contains("oauth2.googleapis.com/token") {
            ok_json(json!({ "access_token": "gw-tok" }))
        } else if u.contains("directory/v1/users/gw-admin") {
            ok_json(json!({
                "id": "gw-u1",
                "primaryEmail": "gw-admin@acme.com",
                "suspended": false,
                "isAdmin": true,
                "isDelegatedAdmin": true,
                "isEnrolledIn2Sv": true
            }))
        } else if u.contains("directory/v1/users/gw-plain") {
            ok_json(json!({
                "id": "gw-u2",
                "primaryEmail": "gw-plain@acme.com",
                "suspended": true,
                "isAdmin": false,
                "isDelegatedAdmin": false,
                "isEnrolledIn2Sv": false
            }))
        } else if u.contains("/users/gw-u1/tokens/client-1") {
            ok_json(json!({ "clientId": "client-1" }))
        } else if u.contains("/groups/admins%40acme.com/members/gw-u1") {
            ok_json(json!({ "id": "gw-u1" }))
        } else if u.contains("/groups/forbidden%40acme.com/members/") {
            status_json(403, json!({ "error": { "message": "Forbidden" } }))
        } else if u.contains("/groups/boom%40acme.com/members/") {
            status_json(500, json!({ "error": { "message": "Internal" } }))
        } else {
            status_json(404, json!({}))
        }
    });

    // Build exhaustive AccountChange cases covering Okta, Entra ID, Google Workspace.
    let mut entra_app_key = make_change(
        AccountChangeProvider::EntraId,
        AccountChangeKind::Key,
        "App",
        "app-present",
        "key-1",
        "secret",
    );
    entra_app_key.owner_type = "Application".to_string();
    let mut entra_app_key_unnamed = entra_app_key.clone();
    entra_app_key_unnamed.object_id = String::new();
    let mut entra_app_gone = entra_app_key.clone();
    entra_app_gone.account_id = "app-missing".to_string();
    let mut entra_app_not_named = entra_app_key.clone();
    entra_app_not_named.account_id = String::new();
    let entra_sp_empty = make_change(
        AccountChangeProvider::EntraId,
        AccountChangeKind::Key,
        "SP",
        "sp-empty",
        "",
        "",
    );
    let mut entra_app_assign = make_change(
        AccountChangeProvider::EntraId,
        AccountChangeKind::App,
        "alice@acme.com",
        "entra-id-1",
        "res-1",
        "Graph",
    );
    entra_app_assign.detail_id = "role-1".to_string();

    let changes = vec![
        // Okta: Account (StillThere wins over Undone across 2 conns), gone w/ id, missing w/o id
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Account,
            "active-u",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Account,
            "gone-u",
            "u-gone-id",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Account,
            "unknown-u",
            "",
            "",
            "",
        ),
        // Okta: Group (NotNamed, by id, by name)
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Group,
            "active-u",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Group,
            "active-u",
            "",
            "g1",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Group,
            "active-u",
            "",
            "",
            "Admins",
        ),
        // Okta: AdminRole (empty -> Undone, matched -> StillThere, unmatched -> CannotTellWhich)
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::AdminRole,
            "deprov-u",
            "",
            "",
            "Super Admin",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::AdminRole,
            "active-u",
            "",
            "",
            "Super Admin",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::AdminRole,
            "active-u",
            "",
            "",
            "Other Role",
        ),
        // Okta: MfaDevice (by id, unnamed active, unnamed empty)
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::MfaDevice,
            "active-u",
            "",
            "f1",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::MfaDevice,
            "active-u",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::MfaDevice,
            "deprov-u",
            "",
            "",
            "",
        ),
        // Okta: App (NotNamed, assigned, not assigned), Key (NotNamed, exists, gone), unsupported Password
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::App,
            "active-u",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::App,
            "active-u",
            "",
            "app-1",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::App,
            "active-u",
            "",
            "app-2",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Key,
            "active-u",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Key,
            "active-u",
            "",
            "tok-1",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Key,
            "active-u",
            "",
            "tok-2",
            "",
        ),
        make_change(
            AccountChangeProvider::Okta,
            AccountChangeKind::Password,
            "active-u",
            "",
            "",
            "",
        ),
        // Entra ID: Key variants
        entra_app_not_named,
        entra_app_gone,
        entra_sp_empty,
        entra_app_key_unnamed,
        entra_app_key,
        // Entra ID: User gone/missing, Account, AdminRole (NotNamed, template_id, name),
        // Group (NotNamed, id, name), App (NotNamed, matched), MfaDevice (added, undated), Trust (NotReadBack)
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::Account,
            "gone",
            "e-gone",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::Account,
            "entra-id-1",
            "entra-id-1",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::Account,
            "entra-disabled",
            "entra-disabled",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::AdminRole,
            "entra-id-1",
            "entra-id-1",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::AdminRole,
            "entra-id-1",
            "entra-id-1",
            "tmpl-1",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::AdminRole,
            "entra-id-1",
            "entra-id-1",
            "",
            "Global Administrator",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::Group,
            "entra-id-1",
            "entra-id-1",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::Group,
            "entra-id-1",
            "entra-id-1",
            "grp-1",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::Group,
            "entra-id-1",
            "entra-id-1",
            "",
            "SecAdmins",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::App,
            "entra-id-1",
            "entra-id-1",
            "",
            "",
        ),
        entra_app_assign,
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::MfaDevice,
            "entra-id-1",
            "entra-id-1",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::MfaDevice,
            "entra-disabled",
            "entra-disabled",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::EntraId,
            AccountChangeKind::Trust,
            "entra-id-1",
            "entra-id-1",
            "",
            "",
        ),
        // Google Workspace: Account (active, suspended, missing), AdminRole (SUPER_ADMIN, delegated, plain),
        // App (NotNamed, present, absent), MfaDevice (2sv on, 2sv off), Group (NotNamed, member, not member, 403 NotGranted, 500 err), Key (NotReadBack)
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Account,
            "gw-admin",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Account,
            "gw-plain",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Account,
            "gw-missing",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::AdminRole,
            "gw-admin",
            "",
            "SUPER_ADMIN",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::AdminRole,
            "gw-admin",
            "",
            "CUSTOM",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::AdminRole,
            "gw-plain",
            "",
            "CUSTOM",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::App,
            "gw-admin",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::App,
            "gw-admin",
            "",
            "client-1",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::App,
            "gw-admin",
            "",
            "client-2",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::MfaDevice,
            "gw-admin",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::MfaDevice,
            "gw-plain",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Group,
            "gw-admin",
            "",
            "",
            "",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Group,
            "gw-admin",
            "",
            "",
            "admins@acme.com",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Group,
            "gw-admin",
            "",
            "",
            "other@acme.com",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Group,
            "gw-admin",
            "",
            "",
            "forbidden@acme.com",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Group,
            "gw-admin",
            "",
            "",
            "boom@acme.com",
        ),
        make_change(
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::Key,
            "gw-admin",
            "",
            "",
            "",
        ),
    ];

    let reading = read_account_changes_state(
        &pool,
        &service,
        transport,
        None,
        None,
        None,
        seeded.project_id,
        &changes,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(reading.answers.len(), changes.len());

    // Spot-check key invariants across all three providers
    assert_eq!(
        reading.answers[0].facts.as_ref().map(|f| f.state),
        Some(AccountChangeState::StillThere),
        "StillThere must win over Undone across two Okta connections"
    );
    assert!(reading.answers[1]
        .facts
        .as_ref()
        .is_some_and(|f| f.is_account_gone));
    assert!(reading.answers[2].facts.is_none());
    assert_eq!(
        reading.answers[8].facts.as_ref().and_then(|f| f.reason),
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );
    // Entra Key present -> StillThere
    assert_eq!(
        reading.answers[23].facts.as_ref().map(|f| f.state),
        Some(AccountChangeState::StillThere)
    );
    // Entra MfaDevice added -> StillThere; undated -> CannotTellWhich
    assert_eq!(
        reading.answers[35].facts.as_ref().map(|f| f.state),
        Some(AccountChangeState::StillThere)
    );
    assert_eq!(
        reading.answers[36].facts.as_ref().and_then(|f| f.reason),
        Some(AccountChangeUnknownReason::CannotTellWhich)
    );
    // Google Workspace Group 403 -> NotGranted; 500 -> error
    let gw_403 = &reading.answers[52];
    assert_eq!(
        gw_403.facts.as_ref().and_then(|f| f.reason),
        Some(AccountChangeUnknownReason::NotGranted)
    );
    let gw_500 = &reading.answers[53];
    assert!(gw_500.error.is_some());
    Ok(())
}

#[derive(Clone, Default)]
struct AwsSelectionMockState {
    sts_calls: Arc<Mutex<Vec<String>>>,
    fail_accounts: Arc<Mutex<HashMap<String, StatusCode>>>,
    expected_external_id: String,
}

async fn handle_sts(
    State(state): State<AwsSelectionMockState>,
    body: Bytes,
) -> (StatusCode, String) {
    let text = String::from_utf8_lossy(&body);
    let form: HashMap<String, String> = url::form_urlencoded::parse(text.as_bytes())
        .into_owned()
        .collect();
    let action = form.get("Action").cloned().unwrap_or_default();
    let role_arn = form.get("RoleArn").cloned().unwrap_or_default();
    let ext_id = form.get("ExternalId").cloned().unwrap_or_default();
    if let Ok(mut calls) = state.sts_calls.lock() {
        calls.push(format!("{action}:{role_arn}:{ext_id}"));
    }
    if action == "GetCallerIdentity" {
        return (
            StatusCode::OK,
            "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>444455556666</Account><Arn>arn:aws:iam::444455556666:user/key</Arn><UserId>AIDAKEY</UserId></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
        );
    }
    if action == "AssumeRole" {
        // Role external-id check probes with a random ExternalId first and expects AccessDenied!
        if ext_id != state.expected_external_id {
            return (
                StatusCode::FORBIDDEN,
                "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Need ExternalId</Message></Error></ErrorResponse>".to_string(),
            );
        }
        if let Ok(fails) = state.fail_accounts.lock() {
            for (acc, status) in fails.iter() {
                if role_arn.contains(acc) {
                    return (
                        *status,
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Cannot assume</Message></Error></ErrorResponse>".to_string(),
                    );
                }
            }
        }
        return (
            StatusCode::OK,
            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIA1234567890</AccessKeyId><SecretAccessKey>sec</SecretAccessKey><SessionToken>tok</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
        );
    }
    (
        StatusCode::BAD_REQUEST,
        "<Error><Code>Invalid</Code></Error>".to_string(),
    )
}

async fn handle_iam_user_only(body: Bytes) -> (StatusCode, String) {
    let text = String::from_utf8_lossy(&body);
    let form: HashMap<String, String> = url::form_urlencoded::parse(text.as_bytes())
        .into_owned()
        .collect();
    if form.get("Action").map(String::as_str) == Some("GetUser") {
        let user = form.get("UserName").cloned().unwrap_or_default();
        return (
            StatusCode::OK,
            format!("<Resp><User><UserName>{user}</UserName><UserId>AIDA1</UserId></User></Resp>"),
        );
    }
    (
        StatusCode::BAD_REQUEST,
        "<ErrorResponse><Error><Code>NoSuchEntity</Code></Error></ErrorResponse>".to_string(),
    )
}

#[tokio::test]
async fn aws_iam_five_step_reader_selection_covers_all_connection_matching_paths() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let seeded = seed_project_with_statuses(&pool, false).await?;

    let mock_state = AwsSelectionMockState {
        expected_external_id: external_id_for_project(&seeded.project_id.to_string()),
        ..AwsSelectionMockState::default()
    };
    if let Ok(mut fails) = mock_state.fail_accounts.lock() {
        fails.insert("777788889999".to_string(), StatusCode::FORBIDDEN);
        fails.insert("888899990000".to_string(), StatusCode::FORBIDDEN);
    }
    let router = Router::new()
        .route("/aws/sts/{region}/", post(handle_sts))
        .route("/aws/iam/{region}/", post(handle_iam_user_only))
        .with_state(mock_state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let clouds = Arc::new(
        Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| format!("clouds: {e}"))?,
    );

    let make_aws = |acc: &str, conn_id: &str| {
        let mut c = make_change(
            AccountChangeProvider::Aws,
            AccountChangeKind::Account,
            "alice",
            "",
            "",
            "",
        );
        c.cloud_account_id = acc.to_string();
        c.cloud_connection_id = conn_id.to_string();
        c
    };

    // 0. Missing clouds or encryption_secret -> has_connection = false
    let no_clouds = read_aws_account_changes(
        &pool,
        None,
        Some(TEST_SECRET),
        None,
        seeded.project_id,
        &[make_aws("111122223333", "")],
    )
    .await;
    assert_eq!(no_clouds.len(), 1);
    assert!(!no_clouds[0].has_connection);

    // Seed 5 AWS CloudConnections covering every step of 5-step reader selection:
    let insert_aws_conn = |name: &'static str, config: Value, secrets: Value| {
        let pool = pool.clone();
        let pid = seeded.project_id;
        async move {
            let id = Uuid::new_v4();
            let enc = encrypt(&secrets.to_string(), TEST_SECRET);
            sqlx::query(
                r#"INSERT INTO "CloudConnection" (
                       "_id", "version", "projectId", "name", "provider", "config", "secrets",
                       "isEnabled", "createdByActorType", "createdAt", "updatedAt"
                   ) VALUES ($1, 1, $2, $3, 'aws', $4, $5, TRUE, 'System', NOW(), NOW())"#,
            )
            .bind(id)
            .bind(pid)
            .bind(name)
            .bind(config)
            .bind(enc)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    // (a) Role connection for account 222233334444 (checking ON)
    let role_conn = insert_aws_conn(
        "Role Acc 2",
        json!({
            "roleArn": "arn:aws:iam::222233334444:role/OneUptimeRead",
            "regions": "us-east-1",
            "securityCaseChecks": "on"
        }),
        json!({}),
    )
    .await?;

    // (b) Role connection for account 333344445555 (checking OFF -> NotGranted with is_checking = false)
    let off_conn = insert_aws_conn(
        "Role Off",
        json!({
            "roleArn": "arn:aws:iam::333344445555:role/OneUptimeRead",
            "regions": "us-east-1",
            "securityCaseChecks": "off"
        }),
        json!({}),
    )
    .await?;

    // (c) Access-key connection (GetCallerIdentity resolves to 444455556666)
    let _key_conn = insert_aws_conn(
        "Access Key",
        json!({
            "authMethod": "aws-access-key",
            "regions": "us-east-1",
            "securityCaseChecks": "on"
        }),
        json!({ "accessKeyId": "AKIAKEY123", "secretAccessKey": "sec-key" }),
    )
    .await?;

    // (d) Organization reader with member role -> reaches member account 555566667777,
    //     fails gracefully on member account 777788889999!
    let org_conn = insert_aws_conn(
        "Org Reader",
        json!({
            "roleArn": "arn:aws:iam::666677778888:role/OneUptimeOrg",
            "memberRoleName": "OneUptimeMember",
            "regions": "us-east-1",
            "securityCaseChecks": "on"
        }),
        json!({}),
    )
    .await?;

    // (e) Failing known role connection for account 888899990000 -> surfaces last_error
    let _fail_conn = insert_aws_conn(
        "Failing Role",
        json!({
            "roleArn": "arn:aws:iam::888899990000:role/OneUptimeBad",
            "regions": "us-east-1",
            "securityCaseChecks": "on"
        }),
        json!({}),
    )
    .await?;

    // Seed CloudAccount mapping account 555566667777 -> org_conn
    sqlx::query(
        r#"INSERT INTO "CloudAccount" (
               "_id", "version", "projectId", "cloudConnectionId", "provider", "accountId", "name",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'aws', '555566667777', 'Member 5', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(org_conn)
    .execute(&pool)
    .await?;

    let changes = vec![
        make_aws("", ""),             // empty account -> NotNamed with has_connection = true
        make_aws("222233334444", ""), // roleArn match
        make_aws("333344445555", &off_conn.to_string()), // direct connection match with checks OFF
        make_aws("444455556666", ""), // access-key GetCallerIdentity match
        make_aws("444455556666", ""), // cached key_accounts & cached session hit
        make_aws("555566667777", ""), // CloudAccount + org member session
        make_aws("777788889999", ""), // unknown account: org member fails silently -> has_connection = false
        make_aws("888899990000", ""), // known role fails sign_in -> last_error surfaced
    ];

    let answers = read_aws_account_changes(
        &pool,
        Some(&clouds),
        Some(TEST_SECRET),
        None,
        seeded.project_id,
        &changes,
    )
    .await;
    assert_eq!(answers.len(), changes.len());

    // 0: empty account_id -> Unknown(NotNamed)
    assert_eq!(
        answers[0].facts.as_ref().and_then(|f| f.reason),
        Some(AccountChangeUnknownReason::NotNamed)
    );
    assert!(answers[0].has_connection);
    // 1: roleArn match -> StillThere via role_conn
    assert_eq!(
        answers[1].facts.as_ref().map(|f| f.state),
        Some(AccountChangeState::StillThere)
    );
    assert_eq!(
        answers[1].reader.as_ref().map(|r| r.connection_id.as_str()),
        Some(role_conn.to_string().as_str())
    );
    // 2: off connection -> NotGranted + is_checking = false
    assert_eq!(
        answers[2].facts.as_ref().and_then(|f| f.reason),
        Some(AccountChangeUnknownReason::NotGranted)
    );
    assert_eq!(
        answers[2].reader.as_ref().map(|r| r.is_checking),
        Some(false)
    );
    // 3 & 4: access-key resolved via STS GetCallerIdentity & cached
    assert_eq!(
        answers[3].facts.as_ref().map(|f| f.state),
        Some(AccountChangeState::StillThere)
    );
    assert_eq!(
        answers[4].facts.as_ref().map(|f| f.state),
        Some(AccountChangeState::StillThere)
    );
    // 5: CloudAccount + org member session
    assert_eq!(
        answers[5].facts.as_ref().map(|f| f.state),
        Some(AccountChangeState::StillThere)
    );
    // 6: org member failure doesn't poison unrelated account -> has_connection = false
    assert!(!answers[6].has_connection);
    // 7: known failing role surfaces error
    assert!(answers[7].error.is_some());

    srv.abort();
    Ok(())
}
