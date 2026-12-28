//! Unit tests for `helpers/aws_policy.rs` and `helpers/account_changes.rs`.

use crate::security_case_step_checks::helpers::{
    get_attack_account_changes, get_aws_identity_provider_id, get_aws_trusted_identity_providers,
    get_aws_trusted_outside_accounts, is_same_aws_policy, read_aws_account_change,
    read_aws_federated_principal, read_aws_policy_document, read_aws_policy_name,
    read_aws_principal_account, read_entra_id_account_change, read_entra_key_identifier,
    read_entra_property_value, read_google_workspace_account_change, read_okta_account_change,
    AccountChangeKind, AccountChangeProvider, AccountChangeSubject, AwsIdentityProviderKind,
    AwsIdentityProviderReach, AWS_EVERY_ACCOUNT,
};
use serde_json::json;

#[test]
fn aws_policy_document_parsing_url_encoding_principals_and_equivalence() -> Result<(), &'static str>
{
    // Rejects None, empty, non-object, missing Statement, invalid JSON
    assert!(read_aws_policy_document(None).is_none());
    assert!(read_aws_policy_document(Some("   ")).is_none());
    assert!(read_aws_policy_document(Some("[1,2,3]")).is_none());
    assert!(read_aws_policy_document(Some(r#"{"Version":"2012-10-17"}"#)).is_none());
    assert!(read_aws_policy_document(Some("not-json")).is_none());

    // Accepts URL-encoded + '+'-space-encoded IAM policy documents
    let encoded = "%7B%22Version%22%3A%222012-10-17%22%2C+%22Statement%22%3A%5B%7B%22Sid%22%3A%22S1%22%2C%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22AWS%22%3A%22arn%3Aaws%3Aiam%3A%3A111122223333%3Aroot%22%7D%2C%22Action%22%3A%22STS%3AAssumeRole%22%2C%22Resource%22%3A%22*%22%2C%22Condition%22%3A%7B%22StringEquals%22%3A%7B%22sts%3AExternalId%22%3A%5B%22b%22%2C%22a%22%5D%7D%7D%7D%5D%7D";
    let doc1 = read_aws_policy_document(Some(encoded)).ok_or("decode url-encoded doc")?;
    let doc2 = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": {
                "Sid": "DifferentSidIgnored",
                "Effect": "Allow",
                "Principal": { "AWS": ["111122223333"] },
                "Action": ["sts:assumerole"],
                "Resource": ["*"],
                "Condition": {
                    "StringEquals": { "sts:ExternalId": ["a", "b"] }
                }
            }
        }"#,
    ))
    .ok_or("parse doc2")?;
    assert!(is_same_aws_policy(&doc1, &doc2));

    // Different condition value -> not same
    let doc3 = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": [{
                "Effect": "Allow",
                "Principal": { "AWS": "111122223333" },
                "Action": "sts:AssumeRole",
                "Resource": "*",
                "Condition": { "StringEquals": { "sts:ExternalId": "other" } }
            }]
        }"#,
    ))
    .ok_or("parse doc3")?;
    assert!(!is_same_aws_policy(&doc1, &doc3));

    // Principal account extraction
    assert_eq!(read_aws_principal_account("*"), AWS_EVERY_ACCOUNT);
    assert_eq!(read_aws_principal_account("123456789012"), "123456789012");
    assert_eq!(
        read_aws_principal_account("arn:aws-us-gov:sts::222233334444:assumed-role/Admin/sess"),
        "222233334444"
    );
    assert_eq!(read_aws_principal_account("arn:aws:s3:::bucket"), "");
    assert_eq!(read_aws_principal_account("not-an-account"), "");

    // Outside accounts: "*" collapses, Deny is ignored, own account excluded, Principal "*" string
    let wildcard_trust = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": [
                { "Effect": "Deny", "Principal": { "AWS": "999999999999" }, "Action": "sts:AssumeRole" },
                { "Effect": "Allow", "Principal": "*", "Action": "sts:AssumeRole" }
            ]
        }"#,
    ))
    .ok_or("parse wildcard trust")?;
    assert_eq!(
        get_aws_trusted_outside_accounts(&wildcard_trust, "111122223333"),
        vec!["*".to_string()]
    );

    let multi_trust = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": [{
                "Effect": "Allow",
                "Principal": { "AWS": ["111122223333", "333344445555", "222233334444", "333344445555"] },
                "Action": "sts:AssumeRole"
            }]
        }"#,
    ))
    .ok_or("parse multi trust")?;
    assert_eq!(
        get_aws_trusted_outside_accounts(&multi_trust, "111122223333"),
        vec!["333344445555".to_string(), "222233334444".to_string()]
    );
    Ok(())
}

#[test]
fn aws_trusted_identity_providers_covers_saml_shared_oidc_own_oidc_and_conditions(
) -> Result<(), &'static str> {
    assert_eq!(
        read_aws_federated_principal("arn:aws:iam::111122223333:saml-provider/OktaSAML"),
        (
            AwsIdentityProviderKind::Saml,
            "OktaSAML".to_string(),
            String::new()
        )
    );
    assert_eq!(
        read_aws_federated_principal(
            "arn:aws:iam::111122223333:oidc-provider/https://token.actions.githubusercontent.com/"
        ),
        (
            AwsIdentityProviderKind::Oidc,
            "token.actions.githubusercontent.com".to_string(),
            "token.actions.githubusercontent.com".to_string()
        )
    );
    assert_eq!(
        read_aws_federated_principal("accounts.google.com"),
        (
            AwsIdentityProviderKind::Oidc,
            "accounts.google.com".to_string(),
            "accounts.google.com".to_string()
        )
    );
    assert_eq!(
        read_aws_federated_principal("ログイン.example"),
        (
            AwsIdentityProviderKind::Oidc,
            "ログイン.example".to_string(),
            "ログイン.example".to_string()
        )
    );
    assert_eq!(
        read_aws_federated_principal("https://Custom.Idp.Example/"),
        (
            AwsIdentityProviderKind::Oidc,
            "Custom.Idp.Example".to_string(),
            "custom.idp.example".to_string()
        )
    );
    assert_eq!(
        get_aws_identity_provider_id(AwsIdentityProviderKind::Oidc, "Accounts.Google.com"),
        "Oidc:accounts.google.com"
    );

    let trust = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": [
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:saml-provider/CorpSAML" },
                    "Action": "sts:AssumeRoleWithSAML"
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/token.actions.githubusercontent.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": {
                        "StringEquals": {
                            "token.actions.githubusercontent.com:aud": "sts.amazonaws.com",
                            "token.actions.githubusercontent.com:sub": ["repo:acme/app:ref:refs/heads/main"]
                        }
                    }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/token.actions.githubusercontent.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": {
                        "StringLike": {
                            "token.actions.githubusercontent.com:sub": "*"
                        }
                    }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/accounts.google.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": {
                        "ForAnyValue:StringEqualsIfExists": {
                            "accounts.google.com:oaud": ["my-client-id"]
                        }
                    }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/idp.acme.internal" },
                    "Action": "sts:AssumeRoleWithWebIdentity"
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/idp2.acme.internal" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": {
                        "StringEquals": {
                            "idp2.acme.internal:sub": "ci-bot"
                        }
                    }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/cognito-identity.amazonaws.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": {
                        "StringEquals": {
                            "cognito-identity.amazonaws.com:aud": "us-east-1:pool-1"
                        }
                    }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/www.amazon.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": {
                        "StringEquals": {
                            "www.amazon.com:app_id": "amzn1.application.123"
                        }
                    }
                }
            ]
        }"#,
    ))
    .ok_or("parse complex provider trust")?;

    let providers = get_aws_trusted_identity_providers(&trust);
    assert_eq!(providers.len(), 7);
    assert_eq!(providers[0].kind, AwsIdentityProviderKind::Saml);
    assert_eq!(providers[0].reach, AwsIdentityProviderReach::SignedIn);

    // GitHub OIDC merged Limited + wildcard "*" -> loosest reach AnyOrganization!
    let gh = providers
        .iter()
        .find(|p| p.name == "token.actions.githubusercontent.com")
        .ok_or("missing github provider")?;
    assert_eq!(gh.reach, AwsIdentityProviderReach::AnyOrganization);

    // Google with IfExists is NOT a tight restriction -> AnyOrganization!
    let google = providers
        .iter()
        .find(|p| p.name == "accounts.google.com")
        .ok_or("missing google provider")?;
    assert_eq!(google.reach, AwsIdentityProviderReach::AnyOrganization);

    // Own OIDC without condition -> Anyone
    let own_unrestricted = providers
        .iter()
        .find(|p| p.name == "idp.acme.internal")
        .ok_or("missing idp.acme.internal")?;
    assert_eq!(own_unrestricted.reach, AwsIdentityProviderReach::Anyone);

    // Own OIDC with sts:RoleSessionName -> Limited
    let own_limited = providers
        .iter()
        .find(|p| p.name == "idp2.acme.internal")
        .ok_or("missing idp2.acme.internal")?;
    assert_eq!(own_limited.reach, AwsIdentityProviderReach::Limited);
    assert_eq!(own_limited.values, vec!["ci-bot".to_string()]);

    // Cognito with aud -> Limited
    let cognito = providers
        .iter()
        .find(|p| p.name == "cognito-identity.amazonaws.com")
        .ok_or("missing cognito")?;
    assert_eq!(cognito.reach, AwsIdentityProviderReach::Limited);

    // Amazon with app_id -> Limited
    let amz = providers
        .iter()
        .find(|p| p.name == "www.amazon.com")
        .ok_or("missing amazon")?;
    assert_eq!(amz.reach, AwsIdentityProviderReach::Limited);
    Ok(())
}

#[test]
fn okta_entra_google_and_aws_account_change_extractors_cover_all_kinds() {
    // --- Okta ---
    let okta_events = [
        // Failed outcome ignored
        json!({
            "time": "2026-04-10T10:00:00Z",
            "productName": "Okta System Log",
            "attributes": { "eventType": "user.lifecycle.create", "outcome.result": "FAILURE" }
        }),
        // Create account
        json!({
            "time": "2026-04-10T10:01:00Z",
            "productName": "Okta",
            "targetUser": "new@acme.com",
            "attributes": {
                "eventType": "user.lifecycle.create",
                "outcome.result": "SUCCESS",
                "target.0.type": "User",
                "target.0.id": "00u1",
                "target.0.alternateId": "new@acme.com"
            }
        }),
        // Group add
        json!({
            "time": "2026-04-10T10:02:00Z",
            "productName": "Okta System Log",
            "attributes": {
                "eventType": "group.user_membership.add",
                "target.0.type": "User",
                "target.0.id": "00u1",
                "target.0.alternateId": "alice@acme.com",
                "target.1.type": "UserGroup",
                "target.1.id": "00g1",
                "target.1.displayName": "Admins"
            }
        }),
        // Factor activate
        json!({
            "time": "2026-04-10T10:03:00Z",
            "productName": "Okta System Log",
            "attributes": {
                "eventType": "user.mfa.factor.activate",
                "target.0.type": "User",
                "target.0.id": "00u1",
                "target.0.alternateId": "alice@acme.com",
                "target.1.type": "Factor",
                "target.1.id": "f1",
                "target.1.displayName": "Okta Verify"
            }
        }),
        // App assignment
        json!({
            "time": "2026-04-10T10:04:00Z",
            "productName": "Okta System Log",
            "attributes": {
                "eventType": "application.user_membership.add",
                "target.0.type": "User",
                "target.0.id": "00u1",
                "target.0.alternateId": "alice@acme.com",
                "target.1.type": "AppInstance",
                "target.1.id": "0oa1",
                "target.1.displayName": "AWS SSO"
            }
        }),
        // API token created (uses actor)
        json!({
            "time": "2026-04-10T10:05:00Z",
            "productName": "Okta System Log",
            "principalUser": "alice@acme.com",
            "attributes": {
                "eventType": "system.api_token.create",
                "actor.id": "00u1",
                "target.0.type": "Token",
                "target.0.id": "tok1",
                "target.0.displayName": "exfil-token"
            }
        }),
    ];
    assert!(read_okta_account_change(&okta_events[0]).is_none());
    let okta_parsed: Vec<_> = okta_events[1..]
        .iter()
        .filter_map(read_okta_account_change)
        .collect();
    assert_eq!(okta_parsed.len(), 5);
    assert_eq!(okta_parsed[0].kind, AccountChangeKind::Account);
    assert_eq!(okta_parsed[1].kind, AccountChangeKind::Group);
    assert_eq!(okta_parsed[2].kind, AccountChangeKind::MfaDevice);
    assert_eq!(okta_parsed[3].kind, AccountChangeKind::App);
    assert_eq!(okta_parsed[4].kind, AccountChangeKind::Key);

    // --- Entra ID ---
    let entra_events = [
        // Non-AuditLogs entra.log ignored
        json!({
            "productName": "Microsoft Entra ID",
            "attributes": { "entra.log": "SignInLogs", "activityDisplayName": "Add user" }
        }),
        // Add user
        json!({
            "time": "2026-04-10T10:10:00Z",
            "productName": "Microsoft Entra ID",
            "attributes": {
                "entra.log": "AuditLogs",
                "activityDisplayName": "Add user",
                "result": "success",
                "targetResources.0.type": "User",
                "targetResources.0.id": "u-1",
                "targetResources.0.userPrincipalName": "bob@acme.com"
            }
        }),
        // Add member to role
        json!({
            "time": "2026-04-10T10:11:00Z",
            "productName": "Microsoft Entra ID",
            "attributes": {
                "entra.log": "AuditLogs",
                "activityDisplayName": "Add member to role",
                "targetResources.0.type": "User",
                "targetResources.0.id": "u-1",
                "targetResources.0.userPrincipalName": "bob@acme.com",
                "targetResources.0.modifiedProperties.0.displayName": "Role.TemplateId",
                "targetResources.0.modifiedProperties.0.newValue": "\"62e90394-69f5-4237-9190-012177145e10\"",
                "targetResources.0.modifiedProperties.1.displayName": "Role.DisplayName",
                "targetResources.0.modifiedProperties.1.newValue": "\"Global Administrator\""
            }
        }),
        // Add member to group
        json!({
            "time": "2026-04-10T10:12:00Z",
            "productName": "Microsoft Entra ID",
            "attributes": {
                "entra.log": "AuditLogs",
                "activityDisplayName": "Add member to group",
                "targetResources.0.type": "User",
                "targetResources.0.id": "u-1",
                "targetResources.0.userPrincipalName": "bob@acme.com",
                "targetResources.0.modifiedProperties.0.displayName": "Group.ObjectID",
                "targetResources.0.modifiedProperties.0.newValue": "\"g-1\"",
                "targetResources.0.modifiedProperties.1.displayName": "Group.DisplayName",
                "targetResources.0.modifiedProperties.1.newValue": "\"SecOps\""
            }
        }),
        // Add app role assignment
        json!({
            "time": "2026-04-10T10:13:00Z",
            "productName": "Microsoft Entra ID",
            "attributes": {
                "entra.log": "AuditLogs",
                "activityDisplayName": "Add app role assignment to user",
                "targetResources.0.type": "User",
                "targetResources.0.id": "u-1",
                "targetResources.0.userPrincipalName": "bob@acme.com",
                "targetResources.1.type": "ServicePrincipal",
                "targetResources.1.id": "sp-1",
                "targetResources.1.displayName": "Payroll"
            }
        }),
        // Register security info (MFA)
        json!({
            "time": "2026-04-10T10:14:00Z",
            "productName": "Microsoft Entra ID",
            "attributes": {
                "entra.log": "AuditLogs",
                "activityDisplayName": "User registered security info",
                "targetResources.0.type": "User",
                "targetResources.0.id": "u-1",
                "targetResources.0.userPrincipalName": "bob@acme.com"
            }
        }),
        // Update application – Certificates and secrets management (with KeyDescription)
        json!({
            "time": "2026-04-10T10:15:00Z",
            "productName": "Microsoft Entra ID",
            "attributes": {
                "entra.log": "AuditLogs",
                "activityDisplayName": "Update application – Certificates and secrets management",
                "targetResources.0.type": "Application",
                "targetResources.0.id": "app-1",
                "targetResources.0.displayName": "CI App",
                "targetResources.0.modifiedProperties.0.displayName": "KeyDescription",
                "targetResources.0.modifiedProperties.0.newValue": "[KeyIdentifier=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee,KeyType=Password,KeyUsage=Verify,DisplayName=backdoor]"
            }
        }),
    ];
    assert!(read_entra_id_account_change(&entra_events[0]).is_none());
    let entra_parsed: Vec<_> = entra_events[1..]
        .iter()
        .filter_map(read_entra_id_account_change)
        .collect();
    assert_eq!(entra_parsed.len(), 6);
    assert_eq!(entra_parsed[0].kind, AccountChangeKind::Account);
    assert_eq!(entra_parsed[1].kind, AccountChangeKind::AdminRole);
    assert_eq!(entra_parsed[1].object_name, "Global Administrator");
    assert_eq!(entra_parsed[2].kind, AccountChangeKind::Group);
    assert_eq!(entra_parsed[3].kind, AccountChangeKind::App);
    assert_eq!(entra_parsed[4].kind, AccountChangeKind::MfaDevice);
    assert_eq!(entra_parsed[5].kind, AccountChangeKind::Key);
    assert_eq!(entra_parsed[5].owner_type, "Application");
    assert_eq!(
        entra_parsed[5].object_id,
        "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
    );

    // --- Google Workspace ---
    let gw_events = [
        json!({
            "time": "2026-04-10T10:20:00Z",
            "productName": "Google Workspace",
            "attributes": {
                "id.applicationName": "admin",
                "event.name": "CREATE_USER",
                "parameters.USER_EMAIL": "carol@acme.com"
            }
        }),
        json!({
            "time": "2026-04-10T10:21:00Z",
            "productName": "Google Workspace",
            "attributes": {
                "id.applicationName": "admin",
                "event.name": "GRANT_ADMIN_PRIVILEGE",
                "parameters.USER_EMAIL": "carol@acme.com"
            }
        }),
        json!({
            "time": "2026-04-10T10:22:00Z",
            "productName": "Google Workspace",
            "attributes": {
                "id.applicationName": "admin",
                "event.name": "ASSIGN_ROLE",
                "parameters.USER_EMAIL": "carol@acme.com",
                "parameters.ROLE_NAME": "Help Desk Admin"
            }
        }),
        json!({
            "time": "2026-04-10T10:23:00Z",
            "productName": "Google Workspace",
            "attributes": {
                "id.applicationName": "token",
                "event.name": "authorize",
                "actor.email": "carol@acme.com",
                "parameters.client_id": "cid-1",
                "parameters.app_name": "Evil App"
            }
        }),
        json!({
            "time": "2026-04-10T10:24:00Z",
            "productName": "Google Workspace",
            "attributes": {
                "id.applicationName": "user_accounts",
                "event.name": "2sv_enroll",
                "actor.email": "carol@acme.com"
            }
        }),
    ];
    let gw_parsed: Vec<_> = gw_events
        .iter()
        .filter_map(read_google_workspace_account_change)
        .collect();
    assert_eq!(gw_parsed.len(), 5);
    assert_eq!(gw_parsed[0].kind, AccountChangeKind::Account);
    assert_eq!(gw_parsed[1].kind, AccountChangeKind::AdminRole);
    assert_eq!(gw_parsed[1].object_id, "SUPER_ADMIN");
    assert_eq!(gw_parsed[2].kind, AccountChangeKind::AdminRole);
    assert_eq!(gw_parsed[2].object_name, "Help Desk Admin");
    assert_eq!(gw_parsed[3].kind, AccountChangeKind::App);
    assert_eq!(gw_parsed[4].kind, AccountChangeKind::MfaDevice);

    // --- AWS IAM (User & Role + multi-policy merge + dedup) ---
    let aws_events = vec![
        // ErrorCode ignored
        json!({
            "vendorName": "AWS",
            "attributes": { "eventSource": "iam.amazonaws.com", "eventName": "CreateUser", "errorCode": "AccessDenied" }
        }),
        json!({
            "time": "2026-04-10T10:30:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "CreateUser",
                "recipientAccountId": "111122223333",
                "requestParameters.userName": "backdoor-user"
            }
        }),
        json!({
            "time": "2026-04-10T10:31:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "CreateAccessKey",
                "recipientAccountId": "111122223333",
                "requestParameters.userName": "backdoor-user",
                "responseElements.accessKey.accessKeyId": "AKIA1234567890"
            }
        }),
        json!({
            "time": "2026-04-10T10:32:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "CreateLoginProfile",
                "recipientAccountId": "111122223333",
                "requestParameters.userName": "backdoor-user"
            }
        }),
        json!({
            "time": "2026-04-10T10:33:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "AddUserToGroup",
                "recipientAccountId": "111122223333",
                "requestParameters.userName": "backdoor-user",
                "requestParameters.groupName": "Admins"
            }
        }),
        json!({
            "time": "2026-04-10T10:34:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "EnableMFADevice",
                "recipientAccountId": "111122223333",
                "requestParameters.userName": "backdoor-user",
                "requestParameters.serialNumber": "arn:aws:iam::111122223333:mfa/totp"
            }
        }),
        json!({
            "time": "2026-04-10T10:35:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "CreateRole",
                "recipientAccountId": "111122223333",
                "requestParameters.roleName": "backdoor-role",
                "responseElements.role.roleId": "AROA12345"
            }
        }),
        json!({
            "time": "2026-04-10T10:36:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "UpdateAssumeRolePolicy",
                "eventID": "ct-trust-1",
                "awsRegion": "us-east-1",
                "recipientAccountId": "111122223333",
                "requestParameters.roleName": "backdoor-role",
                "requestParameters.policyDocument": r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"AWS":"999988887777"},"Action":"sts:AssumeRole"}]}"#
            }
        }),
        json!({
            "time": "2026-04-10T10:37:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "AttachRolePolicy",
                "recipientAccountId": "111122223333",
                "requestParameters.roleName": "backdoor-role",
                "requestParameters.policyArn": "arn:aws:iam::aws:policy/PowerUserAccess"
            }
        }),
        // Two PutRolePolicy writes to same inline policy -> merged in chronological order!
        json!({
            "time": "2026-04-10T10:39:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "PutRolePolicy",
                "eventID": "ct-inline-2",
                "awsRegion": "us-west-2",
                "recipientAccountId": "111122223333",
                "requestParameters.roleName": "backdoor-role",
                "requestParameters.policyName": "inline-admin",
                "requestParameters.policyDocument": r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"*","Resource":"*"}]}"#
            }
        }),
        json!({
            "time": "2026-04-10T10:38:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "PutRolePolicy",
                "eventID": "ct-inline-1",
                "awsRegion": "us-west-2",
                "recipientAccountId": "111122223333",
                "requestParameters.roleName": "backdoor-role",
                "requestParameters.policyName": "inline-admin",
                "requestParameters.policyDocument": r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:*","Resource":"*"}]}"#
            }
        }),
    ];
    assert!(read_aws_account_change(&aws_events[0]).is_none());

    let combined = get_attack_account_changes(None, &aws_events);
    assert_eq!(combined.len(), 9);
    assert!(combined
        .iter()
        .any(|c| c.subject == AccountChangeSubject::Role && c.kind == AccountChangeKind::Trust));
    let inline = combined
        .iter()
        .find(|c| c.subject == AccountChangeSubject::Role && c.object_name == "inline-admin");
    assert!(inline.is_some());
    if let Some(inline) = inline {
        assert_eq!(inline.provider, AccountChangeProvider::Aws);
        assert_eq!(inline.policy_documents.len(), 2);
        // Chronological merge puts earlier write first, later write last
        assert!(inline.policy_documents[0].contains("s3:*"));
        assert!(inline.policy_documents[1].contains("\"*\""));
        assert_eq!(inline.time, "2026-04-10T10:38:00Z");
    }
}

#[test]
fn aws_policy_wildcards_merging_and_account_change_edge_cases() -> Result<(), &'static str> {
    // 1. StringLike wildcards on shared OIDC (org-scoped vs wildcard org vs whole-org aud),
    //    own OIDC aud=sts.amazonaws.com (loose -> Anyone), and two Limited statements merging values.
    let trust = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": [
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/token.actions.githubusercontent.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": { "StringLike": { "token.actions.githubusercontent.com:sub": "repo:acme/*" } }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/token.actions.githubusercontent.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": { "StringLike": { "token.actions.githubusercontent.com:sub": "repo:acme/api:*" } }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/gitlab.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": { "StringLike": { "gitlab.com:sub": "project_path:*/repo" } }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/accounts.google.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": { "StringLike": { "accounts.google.com:aud": "client-*" } }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/own-sts.example" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": { "StringEquals": { "own-sts.example:aud": "sts.amazonaws.com" } }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/own-like.example" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": { "StringLike": { "own-like.example:sub": "ci-*" } }
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/own-like.example" },
                    "Action": "sts:AssumeRoleWithWebIdentity",
                    "Condition": { "StringEquals": { "own-like.example:aud": "custom-aud" } }
                }
            ]
        }"#,
    ))
    .ok_or("parse wildcard trust")?;

    let providers = get_aws_trusted_identity_providers(&trust);
    let gh = providers
        .iter()
        .find(|p| p.name == "token.actions.githubusercontent.com")
        .ok_or("missing gh")?;
    assert_eq!(gh.reach, AwsIdentityProviderReach::Limited);
    assert_eq!(gh.values.len(), 2);

    let gl = providers
        .iter()
        .find(|p| p.name == "gitlab.com")
        .ok_or("missing gl")?;
    assert_eq!(gl.reach, AwsIdentityProviderReach::AnyOrganization);

    let gg = providers
        .iter()
        .find(|p| p.name == "accounts.google.com")
        .ok_or("missing gg")?;
    assert_eq!(gg.reach, AwsIdentityProviderReach::AnyOrganization);

    let own_sts = providers
        .iter()
        .find(|p| p.name == "own-sts.example")
        .ok_or("missing own-sts")?;
    assert_eq!(own_sts.reach, AwsIdentityProviderReach::Anyone);

    let own_like = providers
        .iter()
        .find(|p| p.name == "own-like.example")
        .ok_or("missing own-like")?;
    assert_eq!(own_like.reach, AwsIdentityProviderReach::Limited);

    // 2. is_same_aws_policy exercises nested sorted_json objects & arrays
    let p_a = read_aws_policy_document(Some(
        r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:GetObject","Resource":"*","Extra":{"b":[1,2],"a":true}}]}"#,
    ))
    .ok_or("p_a")?;
    let p_b = read_aws_policy_document(Some(
        r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:getobject","Resource":"*","Extra":{"a":true,"b":[1,2]}}]}"#,
    ))
    .ok_or("p_b")?;
    assert!(is_same_aws_policy(&p_a, &p_b));

    // 3. AccountChange helper & extractor edge branches
    for kind in [
        AccountChangeKind::AdminRole,
        AccountChangeKind::Policy,
        AccountChangeKind::Group,
        AccountChangeKind::App,
        AccountChangeKind::MfaDevice,
        AccountChangeKind::Key,
        AccountChangeKind::Password,
        AccountChangeKind::Account,
        AccountChangeKind::Trust,
    ] {
        assert!(!kind.as_str().is_empty());
    }
    assert_eq!(AccountChangeSubject::Account.as_str(), "Account");
    assert_eq!(AccountChangeSubject::Role.as_str(), "Role");
    assert_eq!(
        AccountChangeProvider::EntraId.as_str(),
        "Microsoft Entra ID"
    );
    assert_eq!(read_entra_property_value("[\"val\"]"), "val");
    assert_eq!(read_entra_key_identifier("no key here"), "");
    assert_eq!(read_entra_key_identifier("KeyIdentifier=short"), "");
    assert_eq!(
        read_entra_key_identifier("KeyIdentifier=zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz"),
        ""
    );
    // A key without an identifier, whose name is in any script.
    assert_eq!(
        read_entra_key_identifier(
            "[KeyIdentifier=,KeyType=Password,DisplayName=Geschäftsschlüssel]"
        ),
        ""
    );
    assert_eq!(read_aws_policy_name("plain-policy"), "plain-policy");
    assert_eq!(
        read_aws_policy_name("arn:aws:iam::aws:policy/"),
        "arn:aws:iam::aws:policy/"
    );

    // Okta edge fallbacks: unknown placeholder, displayName fallback, factor/authenticatorType, unknown eventType
    assert!(read_okta_account_change(&json!({
        "attributes": { "eventType": "unknown.event" }
    }))
    .is_none());
    let okta_mfa = read_okta_account_change(&json!({
        "attributes": {
            "eventType": "user.mfa.factor.activate",
            "target.0.type": "User",
            "target.0.alternateId": "unknown",
            "target.0.displayName": "Alice Display",
            "debugContext.debugData.authenticatorType": "webauthn"
        }
    }))
    .ok_or("okta mfa fallback")?;
    assert_eq!(okta_mfa.account, "Alice Display");
    assert_eq!(okta_mfa.object_name, "webauthn");

    let okta_group_alt = read_okta_account_change(&json!({
        "attributes": {
            "eventType": "group.user_membership.add",
            "target.0.type": "User",
            "target.0.alternateId": "alice@acme.com",
            "target.1.type": "UserGroup",
            "target.1.alternateId": "admins-alt"
        }
    }))
    .ok_or("okta group alt")?;
    assert_eq!(okta_group_alt.object_name, "admins-alt");

    // Entra ID edge fallbacks: activityName field, failed result, Group targetResource, ServicePrincipal.ObjectID
    assert!(read_entra_id_account_change(&json!({
        "activityName": "Add user",
        "attributes": { "result": "failure" }
    }))
    .is_none());
    let entra_group = read_entra_id_account_change(&json!({
        "activityName": "Add member to group",
        "targetUser": "bob@acme.com",
        "attributes": {
            "targetResources.0.type": "Group",
            "targetResources.0.id": "grp-99",
            "targetResources.0.displayName": "Eng"
        }
    }))
    .ok_or("entra group target")?;
    assert_eq!(entra_group.object_id, "grp-99");
    assert_eq!(entra_group.object_name, "Eng");

    let entra_app = read_entra_id_account_change(&json!({
        "activityName": "Add app role assignment to user",
        "targetUser": "bob@acme.com",
        "attributes": {
            "targetResources.0.type": "User",
            "targetResources.0.id": "u-99",
            "targetResources.0.userPrincipalName": "bob@acme.com",
            "targetResources.0.modifiedProperties.0.displayName": "ServicePrincipal.ObjectID",
            "targetResources.0.modifiedProperties.0.newValue": "\"sp-99\"",
            "targetResources.0.modifiedProperties.1.displayName": "ServicePrincipal.DisplayName",
            "targetResources.0.modifiedProperties.1.newValue": "\"Billing\""
        }
    }))
    .ok_or("entra app props")?;
    assert_eq!(entra_app.object_id, "sp-99");
    assert_eq!(entra_app.object_name, "Billing");

    Ok(())
}
