//! Unit tests for `checks/account_fixes.rs` covering every branch of
//! `decide_credentials`, `decide_mfa`, `decide_account_changes`, and their async `StepCheck`
//! implementations.

use super::{dt, empty_target, prev_check, MockEvidence};
use crate::security_case_context::matches::{SecurityCaseMatchesJson, SecurityCaseMatchesSource};
use crate::security_case_step_checks::checks::{
    decide_account_changes, decide_credentials, decide_mfa, get_case_accounts, AccountMfaInput,
    FixAccountChangesStepCheck, FixCredentialsStepCheck, FixMfaStepCheck,
};
use crate::security_case_step_checks::helpers::{
    AccountChange, AccountChangeKind, AccountChangeProvider, AccountChangeSubject,
    AwsIdentityProviderKind, AwsIdentityProviderReach, AwsTrustedIdentityProvider,
    AWS_EVERY_ACCOUNT,
};
use crate::security_case_step_checks::response_plan::{
    ResponsePlan, ResponseTask, RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{
    words, AccountChangeAnswer, AccountChangeFacts, AccountChangePolicyDocument,
    AccountChangeReader, AccountChangeState, AccountChangeUnknownReason, AccountChangesReading,
    AccountFixFacts, AccountFixReading, AccountProductAnswer, EvidenceReadError, ResponseLink,
    SecurityCaseStepCheckState, StepCheck, StepCheckCase, StepCheckContext, StepCheckFactMark,
    STEP_CHECK_MAX_FACTS,
};
use crate::security_signals::entities::{SecurityEntity, ENTITY_IP_ADDRESS, ENTITY_USER};
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

fn make_case(opened: DateTime<Utc>, entities: Vec<SecurityEntity>) -> StepCheckCase {
    StepCheckCase {
        project_id: Uuid::new_v4(),
        security_case_id: Uuid::new_v4(),
        created_at: opened,
        first_detected_at: Some(opened),
        last_detected_at: Some(opened + Duration::minutes(5)),
        entities,
        matches: None,
        plan: ResponsePlan {
            steps: Vec::new(),
            done: 0,
            total: 0,
            checked: 0,
            is_ready_to_mark_contained: false,
            is_containment_verified: false,
            regressed_step_keys: Vec::new(),
        },
        has_incident: false,
    }
}

fn make_change(
    provider: AccountChangeProvider,
    kind: AccountChangeKind,
    subject: AccountChangeSubject,
    account: &str,
    object_name: &str,
) -> AccountChange {
    AccountChange {
        provider,
        kind,
        subject,
        account: account.to_string(),
        account_id: String::new(),
        object_id: String::new(),
        object_name: object_name.to_string(),
        detail_id: String::new(),
        owner_type: String::new(),
        cloud_account_id: "111122223333".to_string(),
        cloud_connection_id: String::new(),
        policy_documents: Vec::new(),
        policy_document_events: Vec::new(),
        event_name: if kind == AccountChangeKind::Policy && subject == AccountChangeSubject::Role {
            "PutRolePolicy".to_string()
        } else if kind == AccountChangeKind::Policy {
            "PutUserPolicy".to_string()
        } else {
            "Event".to_string()
        },
        event_uid: Uuid::new_v4().to_string(),
        time: "2026-04-10T10:00:00Z".to_string(),
    }
}

fn make_facts(provider: &str, state: AccountChangeState) -> AccountChangeFacts {
    AccountChangeFacts {
        provider: provider.to_string(),
        state,
        reason: None,
        policy_document: None,
        is_account_gone: false,
        holding: Vec::new(),
        trusted: Vec::new(),
        providers: Vec::new(),
        url: Some("https://console.aws.amazon.com/iam/home".to_string()),
    }
}

#[test]
fn decide_credentials_covers_all_provider_combinations() -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let after = opened + Duration::minutes(15);
    let before = opened - Duration::minutes(15);

    // 1. No connection -> CannotTell NoConnection
    let no_conn = decide_credentials("alice@acme.com", opened, &AccountFixReading::default());
    assert_eq!(no_conn.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        no_conn.evidence.sentence.template,
        words::CHECK_USER_NO_CONNECTION.into()
    );

    // 2. Password not reset since case opened -> NotDone
    let not_reset = decide_credentials(
        "alice@acme.com",
        opened,
        &AccountFixReading {
            answers: vec![AccountProductAnswer {
                provider: "Okta".to_string(),
                facts: Some(AccountFixFacts {
                    provider: "Okta".to_string(),
                    can_tell_password: true,
                    password_changed_at: Some(before),
                    sessions_ended_at: Some(after),
                    has_mfa: None,
                    url: Some("https://acme-admin.okta.com/u/1".to_string()),
                }),
                error: None,
            }],
        },
    );
    assert_eq!(not_reset.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        not_reset.evidence.sentence.template,
        words::CHECK_FIX_PASSWORD_NOT_RESET.into()
    );

    // 3. Password reset, but sessions NOT ended after case opened -> NotDone
    let sessions_open = decide_credentials(
        "alice@acme.com",
        opened,
        &AccountFixReading {
            answers: vec![AccountProductAnswer {
                provider: "Microsoft Entra ID".to_string(),
                facts: Some(AccountFixFacts {
                    provider: "Microsoft Entra ID".to_string(),
                    can_tell_password: true,
                    password_changed_at: Some(after),
                    sessions_ended_at: Some(before),
                    has_mfa: None,
                    url: None,
                }),
                error: None,
            }],
        },
    );
    assert_eq!(sessions_open.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        sessions_open.evidence.sentence.template,
        words::CHECK_FIX_PASSWORD_SESSIONS_OPEN.into()
    );

    // 4. Read failed -> CannotTell readFailed
    let failed = decide_credentials(
        "alice@acme.com",
        opened,
        &AccountFixReading {
            answers: vec![AccountProductAnswer {
                provider: "Okta".to_string(),
                facts: None,
                error: Some("500 upstream".to_string()),
            }],
        },
    );
    assert_eq!(failed.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(failed.evidence.data.get("readFailed"), Some(&json!(true)));

    // 5. Verified across Okta + Entra + Google (Google cannot tell password -> fact appended)
    let multi_verified = decide_credentials(
        "alice@acme.com",
        opened,
        &AccountFixReading {
            answers: vec![
                AccountProductAnswer {
                    provider: "Okta".to_string(),
                    facts: Some(AccountFixFacts {
                        provider: "Okta".to_string(),
                        can_tell_password: true,
                        password_changed_at: Some(after),
                        sessions_ended_at: Some(after),
                        has_mfa: None,
                        url: Some("https://acme-admin.okta.com/u/1".to_string()),
                    }),
                    error: None,
                },
                AccountProductAnswer {
                    provider: "Microsoft Entra ID".to_string(),
                    facts: Some(AccountFixFacts {
                        provider: "Microsoft Entra ID".to_string(),
                        can_tell_password: true,
                        password_changed_at: Some(after),
                        sessions_ended_at: Some(after),
                        has_mfa: None,
                        url: Some("https://entra.microsoft.com/u/1".to_string()),
                    }),
                    error: None,
                },
                AccountProductAnswer {
                    provider: "Google Workspace".to_string(),
                    facts: Some(AccountFixFacts {
                        provider: "Google Workspace".to_string(),
                        can_tell_password: false,
                        password_changed_at: None,
                        sessions_ended_at: None,
                        has_mfa: None,
                        url: Some("https://admin.google.com/ac/users/1".to_string()),
                    }),
                    error: None,
                },
            ],
        },
    );
    assert_eq!(multi_verified.state, SecurityCaseStepCheckState::Verified);
    assert!(multi_verified.evidence.facts.len() >= 2);
    assert_eq!(multi_verified.evidence.links.len(), 3);

    // 6. Google Workspace only -> CannotTell GoogleCannotTell
    let google_only = decide_credentials(
        "alice@acme.com",
        opened,
        &AccountFixReading {
            answers: vec![AccountProductAnswer {
                provider: "Google Workspace".to_string(),
                facts: Some(AccountFixFacts {
                    provider: "Google Workspace".to_string(),
                    can_tell_password: false,
                    password_changed_at: None,
                    sessions_ended_at: None,
                    has_mfa: None,
                    url: Some("https://admin.google.com/ac/users/1".to_string()),
                }),
                error: None,
            }],
        },
    );
    assert_eq!(google_only.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        google_only.evidence.sentence.template,
        words::CHECK_FIX_PASSWORD_GOOGLE_CANNOT_TELL.into()
    );

    // 7. Account not found in connected product -> CannotTell NotFound
    let not_found = decide_credentials(
        "ghost@acme.com",
        opened,
        &AccountFixReading {
            answers: vec![AccountProductAnswer {
                provider: "Okta".to_string(),
                facts: None,
                error: None,
            }],
        },
    );
    assert_eq!(not_found.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        not_found.evidence.sentence.template,
        words::CHECK_USER_NOT_FOUND.into()
    );
    Ok(())
}

#[test]
fn decide_mfa_and_get_case_accounts_cover_all_branches() -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(30);

    // Case-insensitive dedup & 10-account cap
    let mut entities: Vec<SecurityEntity> = (0..12)
        .map(|i| SecurityEntity::new(ENTITY_USER, &format!("user{i}@acme.com")))
        .collect();
    entities.insert(1, SecurityEntity::new(ENTITY_USER, "USER0@ACME.COM"));
    entities.push(SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.7"));
    let accounts = get_case_accounts(&entities);
    assert_eq!(accounts.len(), 10);
    assert_eq!(accounts[0], "user0@acme.com");

    let target = empty_target(RESPONSE_STEP_KINDS.fix_brute_force, "");

    // 1. No connection
    let no_conn = decide_mfa(
        &[AccountMfaInput {
            user: "alice@acme.com".to_string(),
            reading: Some(AccountFixReading::default()),
        }],
        now,
        &target,
    );
    assert_eq!(no_conn.state, SecurityCaseStepCheckState::CannotTell);

    // 2. Missing MFA -> NotDone (with MFA on + MFA off facts)
    let mfa_off_inputs = vec![
        AccountMfaInput {
            user: "alice@acme.com".to_string(),
            reading: Some(AccountFixReading {
                answers: vec![AccountProductAnswer {
                    provider: "Okta".to_string(),
                    facts: Some(AccountFixFacts {
                        provider: "Okta".to_string(),
                        can_tell_password: false,
                        password_changed_at: None,
                        sessions_ended_at: None,
                        has_mfa: Some(false),
                        url: Some("https://acme-admin.okta.com/u/1".to_string()),
                    }),
                    error: None,
                }],
            }),
        },
        AccountMfaInput {
            user: "bob@acme.com".to_string(),
            reading: Some(AccountFixReading {
                answers: vec![AccountProductAnswer {
                    provider: "Okta".to_string(),
                    facts: Some(AccountFixFacts {
                        provider: "Okta".to_string(),
                        can_tell_password: false,
                        password_changed_at: None,
                        sessions_ended_at: None,
                        has_mfa: Some(true),
                        url: None,
                    }),
                    error: None,
                }],
            }),
        },
    ];
    let not_done = decide_mfa(&mfa_off_inputs, now, &target);
    assert_eq!(not_done.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        not_done.evidence.sentence.template,
        words::CHECK_FIX_MFA_MISSING.into()
    );

    // 3. Previously LooksDone -> Regressed!
    let mut reg_target = target.clone();
    reg_target.previous = Some(prev_check(
        RESPONSE_STEP_KINDS.fix_brute_force,
        SecurityCaseStepCheckState::LooksDone,
        opened + Duration::minutes(10),
        BTreeMap::new(),
    ));
    let regressed = decide_mfa(&mfa_off_inputs, now, &reg_target);
    assert_eq!(regressed.state, SecurityCaseStepCheckState::Regressed);

    // 4. Still regressed -> preserves regressedAt!
    reg_target.previous = Some(prev_check(
        RESPONSE_STEP_KINDS.fix_brute_force,
        SecurityCaseStepCheckState::Regressed,
        opened + Duration::minutes(15),
        BTreeMap::from([(
            "regressedAt".to_string(),
            json!((opened + Duration::minutes(15)).to_rfc3339()),
        )]),
    ));
    let still_reg = decide_mfa(&mfa_off_inputs, now, &reg_target);
    assert_eq!(still_reg.state, SecurityCaseStepCheckState::Regressed);

    // 5. Read failed (named product error vs None reading)
    let named_fail = decide_mfa(
        &[AccountMfaInput {
            user: "alice@acme.com".to_string(),
            reading: Some(AccountFixReading {
                answers: vec![AccountProductAnswer {
                    provider: "Okta".to_string(),
                    facts: None,
                    error: Some("timeout".to_string()),
                }],
            }),
        }],
        now,
        &target,
    );
    assert_eq!(named_fail.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        named_fail.evidence.sentence.template,
        words::CHECK_PRODUCT_READ_FAILED.into()
    );

    let unnamed_fail = decide_mfa(
        &[AccountMfaInput {
            user: "alice@acme.com".to_string(),
            reading: None,
        }],
        now,
        &target,
    );
    assert_eq!(unnamed_fail.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        unnamed_fail.evidence.sentence.template,
        words::CHECK_COULD_NOT_CHECK.into()
    );

    // 6. Not found
    let not_found = decide_mfa(
        &[AccountMfaInput {
            user: "ghost@acme.com".to_string(),
            reading: Some(AccountFixReading {
                answers: vec![AccountProductAnswer {
                    provider: "Okta".to_string(),
                    facts: None,
                    error: None,
                }],
            }),
        }],
        now,
        &target,
    );
    assert_eq!(not_found.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        not_found.evidence.sentence.template,
        words::CHECK_USER_NOT_FOUND.into()
    );
    Ok(())
}

#[test]
fn decide_account_changes_covers_all_kinds_roles_policies_trust_providers_and_reasons(
) -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(30);
    let target = empty_target(RESPONSE_STEP_KINDS.fix_account_changes, "");

    // 1. Empty changes -> CannotTell NoneFound
    let empty_res = decide_account_changes(&[], &AccountChangesReading::default(), now, &target);
    assert_eq!(empty_res.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        empty_res.evidence.sentence.template,
        words::CHECK_ACCOUNT_CHANGES_NONE_FOUND.into()
    );

    // 2. Every AccountChangeKind + Role subject + inline policy + trust + providers + gone
    let user_kinds = [
        (AccountChangeKind::AdminRole, "Super Admin"),
        (AccountChangeKind::Policy, "InlinePol"),
        (AccountChangeKind::Password, ""),
        (AccountChangeKind::Group, "Admins"),
        (AccountChangeKind::App, "AWS SSO"),
        (AccountChangeKind::MfaDevice, "Okta Verify"),
        (AccountChangeKind::Key, "AKIA123"),
        (AccountChangeKind::Account, ""),
    ];
    let mut changes = Vec::new();
    let mut answers = Vec::new();

    for (kind, obj) in user_kinds {
        let ch = make_change(
            AccountChangeProvider::Aws,
            kind,
            AccountChangeSubject::Account,
            "alice",
            obj,
        );
        let mut f = make_facts("AWS", AccountChangeState::StillThere);
        if kind == AccountChangeKind::Policy {
            f.policy_document = Some(AccountChangePolicyDocument::Attack);
        }
        answers.push(AccountChangeAnswer {
            change: ch.clone(),
            facts: Some(f),
            error: None,
            has_connection: true,
            reader: None,
            connection_id: None,
        });
        changes.push(ch);
    }

    // Role Account + Role Trust (wildcard + outside accounts + SAML + OIDC AnyOrganization/Anyone/Limited 1 & 2) + Role Inline Policy
    let role_made = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Account,
        AccountChangeSubject::Role,
        "backdoor-role",
        "",
    );
    let mut role_made_f = make_facts("AWS", AccountChangeState::StillThere);
    role_made_f.trusted = vec![AWS_EVERY_ACCOUNT.to_string()];
    role_made_f.providers = vec![
        AwsTrustedIdentityProvider {
            principal: "arn:aws:iam::111122223333:saml-provider/CorpSAML".to_string(),
            kind: AwsIdentityProviderKind::Saml,
            name: "CorpSAML".to_string(),
            reach: AwsIdentityProviderReach::SignedIn,
            claim: String::new(),
            values: Vec::new(),
        },
        AwsTrustedIdentityProvider {
            principal:
                "arn:aws:iam::111122223333:oidc-provider/token.actions.githubusercontent.com"
                    .to_string(),
            kind: AwsIdentityProviderKind::Oidc,
            name: "token.actions.githubusercontent.com".to_string(),
            reach: AwsIdentityProviderReach::AnyOrganization,
            claim: "sub".to_string(),
            values: Vec::new(),
        },
        AwsTrustedIdentityProvider {
            principal: "arn:aws:iam::111122223333:oidc-provider/idp.acme.internal".to_string(),
            kind: AwsIdentityProviderKind::Oidc,
            name: "idp.acme.internal".to_string(),
            reach: AwsIdentityProviderReach::Anyone,
            claim: "sub".to_string(),
            values: Vec::new(),
        },
        AwsTrustedIdentityProvider {
            principal: "arn:aws:iam::111122223333:oidc-provider/idp2.acme.internal".to_string(),
            kind: AwsIdentityProviderKind::Oidc,
            name: "idp2.acme.internal".to_string(),
            reach: AwsIdentityProviderReach::Limited,
            claim: "sub".to_string(),
            values: vec!["repo:acme/app".to_string()],
        },
        AwsTrustedIdentityProvider {
            principal: "arn:aws:iam::111122223333:oidc-provider/idp3.acme.internal".to_string(),
            kind: AwsIdentityProviderKind::Oidc,
            name: "idp3.acme.internal".to_string(),
            reach: AwsIdentityProviderReach::Limited,
            claim: "aud".to_string(),
            values: vec!["a".to_string(), "b".to_string()],
        },
    ];
    answers.push(AccountChangeAnswer {
        change: role_made.clone(),
        facts: Some(role_made_f),
        error: None,
        has_connection: true,
        reader: None,
        connection_id: None,
    });
    changes.push(role_made);

    // Separate role with ONLY Limited providers (1 value & 2 values) so both fit within ROLE_IDENTITY_PROVIDERS_MAX
    let role_limited = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Trust,
        AccountChangeSubject::Role,
        "limited-role",
        "",
    );
    let mut role_limited_f = make_facts("AWS", AccountChangeState::StillThere);
    role_limited_f.providers = vec![
        AwsTrustedIdentityProvider {
            principal: "arn:aws:iam::111122223333:oidc-provider/idp2.acme.internal".to_string(),
            kind: AwsIdentityProviderKind::Oidc,
            name: "idp2.acme.internal".to_string(),
            reach: AwsIdentityProviderReach::Limited,
            claim: "sub".to_string(),
            values: vec!["repo:acme/app".to_string()],
        },
        AwsTrustedIdentityProvider {
            principal: "arn:aws:iam::111122223333:oidc-provider/idp3.acme.internal".to_string(),
            kind: AwsIdentityProviderKind::Oidc,
            name: "idp3.acme.internal".to_string(),
            reach: AwsIdentityProviderReach::Limited,
            claim: "aud".to_string(),
            values: vec!["a".to_string(), "b".to_string()],
        },
    ];
    answers.push(AccountChangeAnswer {
        change: role_limited.clone(),
        facts: Some(role_limited_f),
        error: None,
        has_connection: true,
        reader: None,
        connection_id: None,
    });
    changes.push(role_limited);

    let role_trust_one = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Trust,
        AccountChangeSubject::Role,
        "trust-one-role",
        "",
    );
    let mut trust_one_f = make_facts("AWS", AccountChangeState::StillThere);
    trust_one_f.trusted = vec!["999988887777".to_string()];
    answers.push(AccountChangeAnswer {
        change: role_trust_one.clone(),
        facts: Some(trust_one_f),
        error: None,
        has_connection: true,
        reader: None,
        connection_id: None,
    });
    changes.push(role_trust_one);

    let role_trust_many = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Trust,
        AccountChangeSubject::Role,
        "trust-many-role",
        "",
    );
    let mut trust_many_f = make_facts("AWS", AccountChangeState::StillThere);
    trust_many_f.trusted = vec!["888877776666".to_string(), "999988887777".to_string()];
    answers.push(AccountChangeAnswer {
        change: role_trust_many.clone(),
        facts: Some(trust_many_f),
        error: None,
        has_connection: true,
        reader: None,
        connection_id: None,
    });
    changes.push(role_trust_many);

    let role_inline = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Policy,
        AccountChangeSubject::Role,
        "backdoor-role",
        "admin-inline",
    );
    let mut role_inline_f = make_facts("AWS", AccountChangeState::StillThere);
    role_inline_f.policy_document = Some(AccountChangePolicyDocument::Attack);
    answers.push(AccountChangeAnswer {
        change: role_inline.clone(),
        facts: Some(role_inline_f),
        error: None,
        has_connection: true,
        reader: None,
        connection_id: None,
    });
    changes.push(role_inline);

    // Run as NotDone, ensuring STEP_CHECK_MAX_FACTS cap keeps role sub-lines grouped!
    let res_still = decide_account_changes(
        &changes,
        &AccountChangesReading {
            answers: answers.clone(),
        },
        now,
        &target,
    );
    assert_eq!(res_still.state, SecurityCaseStepCheckState::NotDone);
    assert!(res_still.evidence.facts.len() <= STEP_CHECK_MAX_FACTS);
    assert!(res_still
        .evidence
        .facts
        .iter()
        .any(|f| f.mark == Some(StepCheckFactMark::Exposed)));

    // Run as Regressed when previously LooksDone
    let mut reg_target = target.clone();
    reg_target.previous = Some(prev_check(
        RESPONSE_STEP_KINDS.fix_account_changes,
        SecurityCaseStepCheckState::LooksDone,
        opened + Duration::minutes(10),
        BTreeMap::new(),
    ));
    let res_reg = decide_account_changes(
        &changes,
        &AccountChangesReading { answers },
        now,
        &reg_target,
    );
    assert_eq!(res_reg.state, SecurityCaseStepCheckState::Regressed);
    assert_eq!(
        res_reg.evidence.sentence.template,
        words::CHECK_ACCOUNT_CHANGES_BACK.into()
    );

    // 3. Undone (all kinds + account gone + role gone + inline policy changed) + Confirm rest
    let mut mixed_changes = Vec::new();
    let mut mixed_answers = Vec::new();
    for (kind, subject, gone, pol_doc) in [
        (
            AccountChangeKind::Account,
            AccountChangeSubject::Account,
            true,
            None,
        ),
        (
            AccountChangeKind::Account,
            AccountChangeSubject::Role,
            true,
            None,
        ),
        (
            AccountChangeKind::Trust,
            AccountChangeSubject::Role,
            false,
            None,
        ),
        (
            AccountChangeKind::Policy,
            AccountChangeSubject::Account,
            false,
            Some(AccountChangePolicyDocument::Changed),
        ),
        (
            AccountChangeKind::Policy,
            AccountChangeSubject::Role,
            false,
            Some(AccountChangePolicyDocument::Changed),
        ),
        (
            AccountChangeKind::AdminRole,
            AccountChangeSubject::Account,
            false,
            None,
        ),
        (
            AccountChangeKind::Password,
            AccountChangeSubject::Account,
            false,
            None,
        ),
        (
            AccountChangeKind::Group,
            AccountChangeSubject::Account,
            false,
            None,
        ),
        (
            AccountChangeKind::App,
            AccountChangeSubject::Account,
            false,
            None,
        ),
        (
            AccountChangeKind::MfaDevice,
            AccountChangeSubject::Account,
            false,
            None,
        ),
        (
            AccountChangeKind::Key,
            AccountChangeSubject::Account,
            false,
            None,
        ),
    ] {
        let ch = make_change(AccountChangeProvider::Aws, kind, subject, "u1", "obj1");
        let mut f = make_facts("AWS", AccountChangeState::Undone);
        f.is_account_gone = gone;
        f.policy_document = pol_doc;
        mixed_answers.push(AccountChangeAnswer {
            change: ch.clone(),
            facts: Some(f),
            error: None,
            has_connection: true,
            reader: None,
            connection_id: None,
        });
        mixed_changes.push(ch);
    }

    // Add unknown/confirm items covering EVERY HowToCheck reason!
    // (a) AWS no connection
    let aws_no_conn = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Policy,
        AccountChangeSubject::Role,
        "r2",
        "pol2",
    );
    mixed_answers.push(AccountChangeAnswer {
        change: aws_no_conn.clone(),
        facts: None,
        error: None,
        has_connection: false,
        reader: None,
        connection_id: None,
    });
    mixed_changes.push(aws_no_conn);

    // (b) AWS NotGranted with is_checking = false
    let aws_off = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Key,
        AccountChangeSubject::Account,
        "u2",
        "AKIA2",
    );
    let mut f_off = make_facts("AWS", AccountChangeState::Unknown);
    f_off.reason = Some(AccountChangeUnknownReason::NotGranted);
    mixed_answers.push(AccountChangeAnswer {
        change: aws_off.clone(),
        facts: Some(f_off),
        error: None,
        has_connection: true,
        reader: Some(AccountChangeReader {
            connection_id: Uuid::new_v4().to_string(),
            is_checking: false,
        }),
        connection_id: None,
    });
    mixed_changes.push(aws_off);

    // (c) AWS NotGranted with is_checking = true (run command again)
    let aws_run_again = make_change(
        AccountChangeProvider::Aws,
        AccountChangeKind::Trust,
        AccountChangeSubject::Role,
        "r3",
        "",
    );
    let mut f_again = make_facts("AWS", AccountChangeState::Unknown);
    f_again.reason = Some(AccountChangeUnknownReason::NotGranted);
    mixed_answers.push(AccountChangeAnswer {
        change: aws_run_again.clone(),
        facts: Some(f_again),
        error: None,
        has_connection: true,
        reader: Some(AccountChangeReader {
            connection_id: Uuid::new_v4().to_string(),
            is_checking: true,
        }),
        connection_id: None,
    });
    mixed_changes.push(aws_run_again);

    // (d) Google Workspace Group NotGranted -> scope hint + OpenSecurityEventConnection link
    let gw_grp = make_change(
        AccountChangeProvider::GoogleWorkspace,
        AccountChangeKind::Group,
        AccountChangeSubject::Account,
        "carol@acme.com",
        "admins@acme.com",
    );
    let mut f_gw = make_facts("Google Workspace", AccountChangeState::Unknown);
    f_gw.reason = Some(AccountChangeUnknownReason::NotGranted);
    mixed_answers.push(AccountChangeAnswer {
        change: gw_grp.clone(),
        facts: Some(f_gw),
        error: None,
        has_connection: true,
        reader: None,
        connection_id: Some(Uuid::new_v4().to_string()),
    });
    mixed_changes.push(gw_grp);

    // (e) Okta no connection + CannotTellWhich
    let okta_no_conn = make_change(
        AccountChangeProvider::Okta,
        AccountChangeKind::AdminRole,
        AccountChangeSubject::Account,
        "dave@acme.com",
        "SUPER_ADMIN",
    );
    mixed_answers.push(AccountChangeAnswer {
        change: okta_no_conn.clone(),
        facts: None,
        error: None,
        has_connection: false,
        reader: None,
        connection_id: None,
    });
    mixed_changes.push(okta_no_conn);

    let okta_cannot_tell = make_change(
        AccountChangeProvider::Okta,
        AccountChangeKind::MfaDevice,
        AccountChangeSubject::Account,
        "dave@acme.com",
        "TOTP",
    );
    let mut f_ctw = make_facts("Okta", AccountChangeState::Unknown);
    f_ctw.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
    mixed_answers.push(AccountChangeAnswer {
        change: okta_cannot_tell.clone(),
        facts: Some(f_ctw),
        error: None,
        has_connection: true,
        reader: None,
        connection_id: None,
    });
    mixed_changes.push(okta_cannot_tell);

    let confirm_rest = decide_account_changes(
        &mixed_changes,
        &AccountChangesReading {
            answers: mixed_answers,
        },
        now,
        &target,
    );
    assert_eq!(confirm_rest.state, SecurityCaseStepCheckState::LooksDone);
    assert_eq!(
        confirm_rest.evidence.sentence.template,
        words::CHECK_ACCOUNT_CHANGES_CONFIRM_REST.into()
    );
    assert!(confirm_rest
        .evidence
        .facts
        .iter()
        .any(|f| f.mark == Some(StepCheckFactMark::HowToCheck)));
    assert!(confirm_rest
        .evidence
        .facts
        .iter()
        .any(|f| matches!(f.link, Some(ResponseLink::OpenCloudConnection { .. }))));
    assert!(confirm_rest.evidence.facts.iter().any(|f| matches!(
        f.link,
        Some(ResponseLink::OpenSecurityEventConnection { .. })
    )));

    // 4. All failed (errors present) -> CannotTell readFailed
    let err_ch = make_change(
        AccountChangeProvider::Okta,
        AccountChangeKind::Group,
        AccountChangeSubject::Account,
        "eve@acme.com",
        "Admins",
    );
    let failed_res = decide_account_changes(
        std::slice::from_ref(&err_ch),
        &AccountChangesReading {
            answers: vec![AccountChangeAnswer {
                change: err_ch.clone(),
                facts: None,
                error: Some("503 unavailable".to_string()),
                has_connection: true,
                reader: None,
                connection_id: None,
            }],
        },
        now,
        &target,
    );
    assert_eq!(failed_res.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        failed_res.evidence.data.get("readFailed"),
        Some(&json!(true))
    );

    // 5. None read back, no error -> CannotTell CannotReadBack
    let unreadable = decide_account_changes(
        std::slice::from_ref(&err_ch),
        &AccountChangesReading {
            answers: vec![AccountChangeAnswer {
                change: err_ch.clone(),
                facts: None,
                error: None,
                has_connection: false,
                reader: None,
                connection_id: None,
            }],
        },
        now,
        &target,
    );
    assert_eq!(unreadable.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        unreadable.evidence.sentence.template,
        words::CHECK_ACCOUNT_CHANGES_CANNOT_READ.into()
    );
    Ok(())
}

#[tokio::test]
async fn account_fix_step_checks_execute_via_mock_evidence() -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(30);
    let case_empty = make_case(opened, Vec::new());
    let case_user = make_case(
        opened,
        vec![SecurityEntity::new(ENTITY_USER, "alice@acme.com")],
    );
    let mock_ok = MockEvidence::default();

    // 1. FixCredentialsStepCheck: empty user -> None; error -> read_failed; ok -> CannotTell
    let cred_check = FixCredentialsStepCheck;
    assert_eq!(cred_check.kind(), RESPONSE_STEP_KINDS.fix_credentials);
    assert!(cred_check.interval_in_minutes() > 0);
    let empty_cred = empty_target(RESPONSE_STEP_KINDS.fix_credentials, "");
    assert!(cred_check
        .check(&StepCheckContext {
            security_case: &case_empty,
            target: &empty_cred,
            now,
            evidence: &mock_ok,
        })
        .await
        .is_none());

    let mut mock_err = MockEvidence {
        account_credentials: Err(EvidenceReadError::Failed("pg err".to_string())),
        ..MockEvidence::default()
    };
    let user_cred = empty_target(RESPONSE_STEP_KINDS.fix_credentials, "alice@acme.com");
    let cred_err = cred_check
        .check(&StepCheckContext {
            security_case: &case_user,
            target: &user_cred,
            now,
            evidence: &mock_err,
        })
        .await
        .ok_or("expected cred read_failed")?;
    assert_eq!(cred_err.evidence.data.get("readFailed"), Some(&json!(true)));

    let cred_ok = cred_check
        .check(&StepCheckContext {
            security_case: &case_user,
            target: &user_cred,
            now,
            evidence: &mock_ok,
        })
        .await
        .ok_or("expected cred result")?;
    assert_eq!(cred_ok.state, SecurityCaseStepCheckState::CannotTell);

    // 2. FixMfaStepCheck: no accounts -> None; error -> readFailed; ok -> CannotTell
    let mfa_check = FixMfaStepCheck;
    assert_eq!(mfa_check.kind(), RESPONSE_STEP_KINDS.fix_brute_force);
    assert!(mfa_check.interval_in_minutes() > 0);
    let mfa_target = empty_target(RESPONSE_STEP_KINDS.fix_brute_force, "");
    assert!(mfa_check
        .check(&StepCheckContext {
            security_case: &case_empty,
            target: &mfa_target,
            now,
            evidence: &mock_ok,
        })
        .await
        .is_none());
    mock_err.account_mfa = Err(EvidenceReadError::Failed("mfa err".to_string()));
    let mfa_err = mfa_check
        .check(&StepCheckContext {
            security_case: &case_user,
            target: &mfa_target,
            now,
            evidence: &mock_err,
        })
        .await
        .ok_or("expected mfa err result")?;
    assert_eq!(mfa_err.evidence.data.get("readFailed"), Some(&json!(true)));

    // 3. FixAccountChangesStepCheck: kept events error -> read_failed; changes error -> read_failed; ok
    let ac_check = FixAccountChangesStepCheck;
    assert_eq!(ac_check.kind(), RESPONSE_STEP_KINDS.fix_account_changes);
    assert!(ac_check.interval_in_minutes() > 0);
    let ac_target = empty_target(RESPONSE_STEP_KINDS.fix_account_changes, "");
    mock_err.kept_events = Err(EvidenceReadError::Failed("kept err".to_string()));
    let ac_kept_err = ac_check
        .check(&StepCheckContext {
            security_case: &case_user,
            target: &ac_target,
            now,
            evidence: &mock_err,
        })
        .await
        .ok_or("expected kept err")?;
    assert_eq!(
        ac_kept_err.evidence.data.get("readFailed"),
        Some(&json!(true))
    );

    mock_err.kept_events = Ok(vec![json!({
        "time": "2026-04-10T10:01:00Z",
        "productName": "Okta System Log",
        "targetUser": "alice@acme.com",
        "attributes": {
            "eventType": "user.account.privilege.grant",
            "outcome.result": "SUCCESS",
            "debugContext.debugData.privilegeGranted": "SUPER_ADMIN"
        }
    })]);
    mock_err.account_changes = Err(EvidenceReadError::Failed("readback err".to_string()));
    let ac_rb_err = ac_check
        .check(&StepCheckContext {
            security_case: &case_user,
            target: &ac_target,
            now,
            evidence: &mock_err,
        })
        .await
        .ok_or("expected readback err")?;
    assert_eq!(
        ac_rb_err.evidence.data.get("readFailed"),
        Some(&json!(true))
    );

    let mut target_done_task = ac_target;
    target_done_task.task = Some(ResponseTask {
        id: "t1".to_string(),
        response_step_key: RESPONSE_STEP_KINDS.fix_account_changes.to_string(),
        is_done: true,
        done_at: Some(now - Duration::minutes(5)),
        done_by_name: None,
    });
    let ac_empty = ac_check
        .check(&StepCheckContext {
            security_case: &case_user,
            target: &target_done_task,
            now,
            evidence: &mock_ok,
        })
        .await
        .ok_or("expected empty changes result")?;
    assert_eq!(ac_empty.state, SecurityCaseStepCheckState::CannotTell);
    Ok(())
}

/// A case that was read in part may lack a change that still stands: its check says nothing.
#[tokio::test]
async fn account_changes_are_not_judged_by_a_case_that_was_read_in_part() -> Result<(), &'static str>
{
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let mut case = make_case(opened, Vec::new());
    let target = empty_target(RESPONSE_STEP_KINDS.fix_account_changes, "");
    for failed_sources in [Vec::new(), vec![SecurityCaseMatchesSource::Events]] {
        let is_whole = failed_sources.is_empty();
        case.matches = Some(SecurityCaseMatchesJson {
            detections: Vec::new(),
            detection_count: 1,
            unreadable_sources: Vec::new(),
            failed_sources,
            unvouched_addresses: None,
        });
        let checked = FixAccountChangesStepCheck
            .check(&StepCheckContext {
                security_case: &case,
                target: &target,
                now: opened + Duration::minutes(30),
                evidence: &MockEvidence::default(),
            })
            .await
            .ok_or("no check")?;
        let is_unread = checked.evidence.data.get("readFailed") == Some(&json!(true));
        assert_eq!(is_unread, !is_whole);
    }
    Ok(())
}
