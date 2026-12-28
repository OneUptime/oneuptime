//! Credential reset, MFA enforcement, and account-change rollback step checks.

use super::*;
use crate::security_case_step_checks::helpers::{
    get_attack_account_changes, is_aws_identity_provider_open, AccountChange, AccountChangeKind,
    AccountChangeProvider, AccountChangeSubject, AwsIdentityProviderReach,
    AwsTrustedIdentityProvider, AWS_EVERY_ACCOUNT, AWS_IAM_INLINE_POLICY_CALLS,
};
use crate::security_case_step_checks::response_plan::RESPONSE_STEP_KINDS;
use crate::security_case_step_checks::types::{
    evidence_of, is_step_check_fact_mark_under_line, is_still_regressed, iso_millis,
    plain_sentence, read_step_check_data_time, sentence, words, AccountChangeAnswer,
    AccountChangeFacts, AccountChangePolicyDocument, AccountChangeReader, AccountChangeState,
    AccountChangeUnknownReason, AccountChangesReading, AccountFixFacts, AccountFixReading,
    AccountProductAnswer, EvidenceBuilder, ResponseLink, SecurityCaseStepCheckSentence,
    SecurityCaseStepCheckState, SentenceExtras, StepCheck, StepCheckContext, StepCheckFactMark,
    StepCheckResult, StepCheckTarget, STEP_CHECK_DOCS_PATH, STEP_CHECK_MAX_FACTS,
};
use crate::security_signals::entities::{SecurityEntity, ENTITY_USER};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

// ============================================================================
// 11 & 12. FixCredentialsStepCheck & FixMfaStepCheck (`FixAccountStepChecks.ts`)
// ============================================================================

/// Maximum accounts read by `fix:brute-force` (`FIX_MFA_MAX_ACCOUNTS`).
pub const FIX_MFA_MAX_ACCOUNTS: usize = 10;

pub(super) fn account_provider_link(facts: &AccountFixFacts) -> Option<ResponseLink> {
    facts.url.as_ref().map(|url| ResponseLink::OpenProvider {
        provider: facts.provider.clone(),
        url: url.clone(),
    })
}

pub(super) fn account_read_failed(
    value: &str,
    failed: &[&AccountProductAnswer],
) -> StepCheckResult {
    let provider = failed.first().map(|f| f.provider.as_str()).unwrap_or("");
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(
                words::CHECK_PRODUCT_READ_FAILED,
                [("value", value), ("provider", provider)],
            ),
            facts: failed
                .iter()
                .map(|f| {
                    plain_sentence(
                        words::CHECK_PRODUCT_SAID,
                        [
                            ("provider", f.provider.as_str()),
                            ("error", f.error.as_deref().unwrap_or("")),
                        ],
                    )
                })
                .collect(),
            links: Vec::new(),
            docs_path: None,
            data: data_map([("readFailed", json!(true)), ("provider", json!(provider))]),
        }),
        recheck_in_minutes: Some(5),
    }
}

pub(super) fn account_no_connection(user: &str) -> StepCheckResult {
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_USER_NO_CONNECTION, [("user", user)]),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
            data: data_map([("reason", json!("NoConnection"))]),
        }),
        recheck_in_minutes: None,
    }
}

pub(super) fn account_not_found(user: &str, answers: &[AccountProductAnswer]) -> StepCheckResult {
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_USER_NOT_FOUND, [("user", user)]),
            facts: answers
                .iter()
                .map(|a| {
                    plain_sentence(
                        words::CHECK_FACT_NO_ACCOUNT,
                        [("provider", a.provider.as_str()), ("value", user)],
                    )
                })
                .collect(),
            links: Vec::new(),
            docs_path: None,
            data: data_map([("reason", json!("NotFound"))]),
        }),
        recheck_in_minutes: None,
    }
}

/// Pure decision function for `fix:credentials` (`decideCredentials`).
pub fn decide_credentials(
    user: &str,
    case_opened_at: DateTime<Utc>,
    reading: &AccountFixReading,
) -> StepCheckResult {
    if reading.answers.is_empty() {
        return account_no_connection(user);
    }
    let found: Vec<&AccountFixFacts> = reading
        .answers
        .iter()
        .filter_map(|a| a.facts.as_ref())
        .collect();
    let tellable: Vec<&AccountFixFacts> = found
        .iter()
        .copied()
        .filter(|f| f.can_tell_password)
        .collect();
    let links: Vec<Option<ResponseLink>> = found.iter().map(|f| account_provider_link(f)).collect();

    if let Some(&not_reset) = tellable
        .iter()
        .find(|f| !f.password_changed_at.is_some_and(|t| t >= case_opened_at))
    {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_FIX_PASSWORD_NOT_RESET,
                    [("user", user), ("provider", not_reset.provider.as_str())],
                ),
                facts: Vec::new(),
                links,
                docs_path: None,
                data: data_map([
                    ("provider", json!(not_reset.provider)),
                    (
                        "passwordChangedAt",
                        opt_time_val(not_reset.password_changed_at),
                    ),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(&sessions_open) = tellable
        .iter()
        .find(|f| !f.sessions_ended_at.is_some_and(|t| t >= case_opened_at))
    {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_FIX_PASSWORD_SESSIONS_OPEN,
                    [
                        ("user", user),
                        ("provider", sessions_open.provider.as_str()),
                    ],
                    SentenceExtras {
                        times: BTreeMap::from([(
                            "time".to_string(),
                            sessions_open.password_changed_at,
                        )]),
                        ..SentenceExtras::default()
                    },
                ),
                facts: Vec::new(),
                links,
                docs_path: None,
                data: data_map([
                    ("provider", json!(sessions_open.provider)),
                    (
                        "passwordChangedAt",
                        opt_time_val(sessions_open.password_changed_at),
                    ),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    let failed: Vec<&AccountProductAnswer> = reading
        .answers
        .iter()
        .filter(|a| a.error.as_deref().is_some_and(|e| !e.is_empty()))
        .collect();
    if !failed.is_empty() {
        return account_read_failed(user, &failed);
    }

    let cannot_tell: Vec<&AccountFixFacts> = found
        .iter()
        .copied()
        .filter(|f| !f.can_tell_password)
        .collect();

    if let Some(&first) = tellable.first() {
        let make_reset = |f: &AccountFixFacts| -> SecurityCaseStepCheckSentence {
            sentence(
                words::CHECK_FIX_PASSWORD_RESET,
                [("user", user), ("provider", f.provider.as_str())],
                SentenceExtras {
                    times: BTreeMap::from([
                        ("time".to_string(), f.password_changed_at),
                        ("ended".to_string(), f.sessions_ended_at),
                    ]),
                    ..SentenceExtras::default()
                },
            )
        };
        let mut facts: Vec<SecurityCaseStepCheckSentence> =
            tellable.iter().skip(1).map(|f| make_reset(f)).collect();
        for _ in &cannot_tell {
            facts.push(plain_sentence(
                words::CHECK_FIX_PASSWORD_GOOGLE_CANNOT_TELL,
                [("user", user)],
            ));
        }
        return StepCheckResult {
            state: SecurityCaseStepCheckState::Verified,
            evidence: evidence_of(EvidenceBuilder {
                sentence: make_reset(first),
                facts,
                links,
                docs_path: None,
                data: data_map([
                    ("provider", json!(first.provider)),
                    ("passwordChangedAt", opt_time_val(first.password_changed_at)),
                    ("sessionsEndedAt", opt_time_val(first.sessions_ended_at)),
                    ("doneSince", opt_time_val(first.password_changed_at)),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if !cannot_tell.is_empty() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_FIX_PASSWORD_GOOGLE_CANNOT_TELL,
                    [("user", user)],
                ),
                facts: Vec::new(),
                links,
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: data_map([("reason", json!("PasswordTimeUnknown"))]),
            }),
            recheck_in_minutes: None,
        };
    }

    account_not_found(user, &reading.answers)
}

/// `fix:credentials` step check (`FixCredentialsStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FixCredentialsStepCheck;

#[async_trait]
impl StepCheck for FixCredentialsStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.fix_credentials
    }

    fn interval_in_minutes(&self) -> i64 {
        15
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let user = context.target.value.as_str();
        if user.is_empty() {
            return None;
        }
        let reading = match context
            .evidence
            .read_account_credentials(user, context.security_case.created_at)
            .await
        {
            Ok(r) => r,
            Err(_) => {
                return Some(StepCheckResult {
                    state: SecurityCaseStepCheckState::CannotTell,
                    evidence: evidence_of(EvidenceBuilder {
                        sentence: plain_sentence(
                            words::CHECK_COULD_NOT_CHECK,
                            Vec::<(&str, &str)>::new(),
                        ),
                        facts: Vec::new(),
                        links: Vec::new(),
                        docs_path: None,
                        data: data_map([("readFailed", json!(true))]),
                    }),
                    recheck_in_minutes: Some(5),
                });
            }
        };
        Some(decide_credentials(
            user,
            context.security_case.created_at,
            &reading,
        ))
    }
}

/// Distinct user entities on the case, capped at [`FIX_MFA_MAX_ACCOUNTS`] (`getCaseAccounts`).
pub fn get_case_accounts(entities: &[SecurityEntity]) -> Vec<String> {
    let mut accounts: Vec<String> = Vec::new();
    for e in entities {
        let val = e.value.trim();
        if e.entity_type == ENTITY_USER
            && !val.is_empty()
            && !accounts.iter().any(|a| a.eq_ignore_ascii_case(val))
        {
            accounts.push(val.to_string());
            if accounts.len() >= FIX_MFA_MAX_ACCOUNTS {
                break;
            }
        }
    }
    accounts
}

/// One account's MFA input (`AccountMfaInput`).
#[derive(Debug, Clone)]
pub struct AccountMfaInput {
    /// Account name/email.
    pub user: String,
    /// Product readings (`None` if the read threw).
    pub reading: Option<AccountFixReading>,
}

/// Pure decision function for `fix:brute-force` (`decideMfa`).
pub fn decide_mfa(
    accounts: &[AccountMfaInput],
    now: DateTime<Utc>,
    target: &StepCheckTarget,
) -> StepCheckResult {
    let first_user = accounts.first().map(|a| a.user.as_str()).unwrap_or("");
    if accounts
        .iter()
        .all(|a| a.reading.as_ref().is_some_and(|r| r.answers.is_empty()))
    {
        return account_no_connection(first_user);
    }

    let mut with_mfa: Vec<(&str, &AccountFixFacts)> = Vec::new();
    let mut without: Vec<(&str, &AccountFixFacts)> = Vec::new();
    let mut failed: Vec<(&str, Vec<&AccountProductAnswer>)> = Vec::new();
    let mut links: Vec<Option<ResponseLink>> = Vec::new();

    for account in accounts {
        let Some(reading) = &account.reading else {
            failed.push((account.user.as_str(), Vec::new()));
            continue;
        };
        let found: Vec<&AccountFixFacts> = reading
            .answers
            .iter()
            .filter_map(|a| a.facts.as_ref())
            .collect();
        for f in &found {
            links.push(account_provider_link(f));
        }
        let off = found.iter().copied().find(|f| f.has_mfa == Some(false));
        let fail_ans: Vec<&AccountProductAnswer> = reading
            .answers
            .iter()
            .filter(|a| a.error.as_deref().is_some_and(|e| !e.is_empty()))
            .collect();
        if let Some(off_f) = off {
            without.push((account.user.as_str(), off_f));
        } else if !fail_ans.is_empty() {
            failed.push((account.user.as_str(), fail_ans));
        } else if let Some(&first_f) = found.first() {
            with_mfa.push((account.user.as_str(), first_f));
        }
    }

    let mut facts: Vec<SecurityCaseStepCheckSentence> = Vec::new();
    for &(user, f) in &without {
        facts.push(plain_sentence(
            words::CHECK_FIX_FACT_MFA_OFF,
            [("user", user), ("provider", f.provider.as_str())],
        ));
    }
    for &(user, f) in &with_mfa {
        facts.push(plain_sentence(
            words::CHECK_FIX_FACT_MFA_ON,
            [("user", user), ("provider", f.provider.as_str())],
        ));
    }

    if let Some(&(first_without_user, _)) = without.first() {
        let line = sentence(
            words::CHECK_FIX_MFA_MISSING,
            [("user", first_without_user)],
            SentenceExtras {
                numbers: BTreeMap::from([(
                    "total".to_string(),
                    (without.len() + with_mfa.len()) as f64,
                )]),
                count: Some(without.len() as i64),
                ..SentenceExtras::default()
            },
        );
        let was_holding = target
            .previous
            .as_ref()
            .is_some_and(|p| p.state.is_holding())
            || is_still_regressed(target);
        if was_holding {
            let regressed_at = if is_still_regressed(target) {
                target
                    .previous
                    .as_ref()
                    .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
            } else {
                None
            }
            .unwrap_or(now);
            return StepCheckResult {
                state: SecurityCaseStepCheckState::Regressed,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: line,
                    facts,
                    links,
                    docs_path: None,
                    data: data_map([
                        ("regressedAt", json!(iso_millis(regressed_at))),
                        ("without", json!(without.len())),
                    ]),
                }),
                recheck_in_minutes: None,
            };
        }
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: line,
                facts,
                links,
                docs_path: None,
                data: data_map([
                    ("without", json!(without.len())),
                    ("with", json!(with_mfa.len())),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(&(failed_user, _)) = failed.first() {
        let named_answers: Vec<&AccountProductAnswer> = failed
            .iter()
            .flat_map(|(_, ans)| ans.iter().copied())
            .filter(|a| !a.provider.is_empty())
            .collect();
        if named_answers.is_empty() {
            return StepCheckResult {
                state: SecurityCaseStepCheckState::CannotTell,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: plain_sentence(
                        words::CHECK_COULD_NOT_CHECK,
                        Vec::<(&str, &str)>::new(),
                    ),
                    facts: Vec::new(),
                    links: Vec::new(),
                    docs_path: None,
                    data: data_map([("readFailed", json!(true))]),
                }),
                recheck_in_minutes: Some(5),
            };
        }
        return account_read_failed(failed_user, &named_answers);
    }

    if with_mfa.is_empty() {
        let answers = accounts
            .first()
            .and_then(|a| a.reading.as_ref())
            .map(|r| r.answers.as_slice())
            .unwrap_or(&[]);
        return account_not_found(first_user, answers);
    }

    let done_since = target
        .previous
        .as_ref()
        .filter(|p| p.state.is_holding())
        .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "doneSince"))
        .unwrap_or(now);

    StepCheckResult {
        state: SecurityCaseStepCheckState::LooksDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: sentence(
                words::CHECK_FIX_MFA_ALL,
                Vec::<(&str, &str)>::new(),
                SentenceExtras {
                    count: Some(with_mfa.len() as i64),
                    ..SentenceExtras::default()
                },
            ),
            facts,
            links,
            docs_path: None,
            data: data_map([
                ("with", json!(with_mfa.len())),
                ("doneSince", json!(iso_millis(done_since))),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

/// `fix:brute-force` step check (`FixMfaStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FixMfaStepCheck;

#[async_trait]
impl StepCheck for FixMfaStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.fix_brute_force
    }

    fn interval_in_minutes(&self) -> i64 {
        60
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let users = get_case_accounts(&context.security_case.entities);
        if users.is_empty() {
            return None;
        }
        let mut accounts = Vec::with_capacity(users.len());
        for user in users {
            let reading = context.evidence.read_account_mfa(&user).await.ok();
            accounts.push(AccountMfaInput { user, reading });
        }
        Some(decide_mfa(&accounts, context.now, context.target))
    }
}

// ============================================================================
// 13. FixAccountChangesStepCheck (`FixAccountChangesStepCheck.ts`)
// ============================================================================

/// Maximum identity providers named under one role (`ROLE_IDENTITY_PROVIDERS_MAX`).
pub const ROLE_IDENTITY_PROVIDERS_MAX: usize = 3;
pub(super) const MAX_PROVIDER_LINKS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChangeOutcome {
    Still,
    Undone,
    Confirm,
    Failed,
}

pub(super) struct ReadChange<'a> {
    pub(super) change: &'a AccountChange,
    pub(super) outcome: ChangeOutcome,
    pub(super) facts: Option<&'a AccountChangeFacts>,
    pub(super) error: &'a str,
    pub(super) has_connection: bool,
    pub(super) reader: Option<&'a AccountChangeReader>,
    pub(super) connection_id: Option<&'a str>,
}

/// Whether `change` is an AWS IAM inline policy write (`isInlinePolicyChange`).
pub fn is_inline_policy_change(change: &AccountChange) -> bool {
    change.provider == AccountChangeProvider::Aws
        && change.kind == AccountChangeKind::Policy
        && AWS_IAM_INLINE_POLICY_CALLS.contains(&change.event_name.as_str())
}

pub(super) fn inline_policy_sentence_of(
    change: &AccountChange,
    facts: Option<&AccountChangeFacts>,
    outcome: ChangeOutcome,
) -> Option<&'static str> {
    if !is_inline_policy_change(change) {
        return None;
    }
    if outcome == ChangeOutcome::Undone
        && facts.and_then(|f| f.policy_document) != Some(AccountChangePolicyDocument::Changed)
    {
        return None;
    }
    let is_role = change.subject == AccountChangeSubject::Role;
    Some(match (outcome, is_role) {
        (ChangeOutcome::Still, false) => words::CHECK_ACCOUNT_CHANGE_INLINE_POLICY_STILL,
        (ChangeOutcome::Still, true) => words::CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_STILL,
        (ChangeOutcome::Undone, false) => words::CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CHANGED,
        (ChangeOutcome::Undone, true) => words::CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CHANGED,
        (ChangeOutcome::Confirm, false) => words::CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CONFIRM,
        (ChangeOutcome::Confirm, true) => words::CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CONFIRM,
        (ChangeOutcome::Failed, _) => return None,
    })
}

pub(super) fn account_change_sentence_of(
    change: &AccountChange,
    outcome: ChangeOutcome,
) -> &'static str {
    let is_role = change.subject == AccountChangeSubject::Role;
    if is_role {
        match (outcome, change.kind) {
            (ChangeOutcome::Still, AccountChangeKind::Account) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_MADE_STILL
            }
            (ChangeOutcome::Still, AccountChangeKind::Trust) => {
                return words::CHECK_ACCOUNT_CHANGE_TRUST_STILL
            }
            (ChangeOutcome::Still, AccountChangeKind::Policy) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_POLICY_STILL
            }
            (ChangeOutcome::Undone, AccountChangeKind::Account) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_MADE_UNDONE
            }
            (ChangeOutcome::Undone, AccountChangeKind::Trust) => {
                return words::CHECK_ACCOUNT_CHANGE_TRUST_UNDONE
            }
            (ChangeOutcome::Undone, AccountChangeKind::Policy) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_POLICY_UNDONE
            }
            (ChangeOutcome::Confirm, AccountChangeKind::Account) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_MADE_CONFIRM
            }
            (ChangeOutcome::Confirm, AccountChangeKind::Trust) => {
                return words::CHECK_ACCOUNT_CHANGE_TRUST_CONFIRM
            }
            (ChangeOutcome::Confirm, AccountChangeKind::Policy) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_POLICY_CONFIRM
            }
            _ => {}
        }
    }
    match (outcome, change.kind) {
        (ChangeOutcome::Still, AccountChangeKind::AdminRole) => {
            words::CHECK_ACCOUNT_CHANGE_ROLE_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Policy) => {
            words::CHECK_ACCOUNT_CHANGE_POLICY_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Password) => {
            words::CHECK_ACCOUNT_CHANGE_PASSWORD_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Group) => words::CHECK_ACCOUNT_CHANGE_GROUP_STILL,
        (ChangeOutcome::Still, AccountChangeKind::App) => words::CHECK_ACCOUNT_CHANGE_APP_STILL,
        (ChangeOutcome::Still, AccountChangeKind::MfaDevice) => {
            words::CHECK_ACCOUNT_CHANGE_MFA_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Key) => words::CHECK_ACCOUNT_CHANGE_KEY_STILL,
        (ChangeOutcome::Still, AccountChangeKind::Account) => {
            words::CHECK_ACCOUNT_CHANGE_ACCOUNT_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Trust) => words::CHECK_ACCOUNT_CHANGE_TRUST_STILL,
        (ChangeOutcome::Undone, AccountChangeKind::AdminRole) => {
            words::CHECK_ACCOUNT_CHANGE_ROLE_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Policy) => {
            words::CHECK_ACCOUNT_CHANGE_POLICY_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Password) => {
            words::CHECK_ACCOUNT_CHANGE_PASSWORD_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Group) => {
            words::CHECK_ACCOUNT_CHANGE_GROUP_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::App) => words::CHECK_ACCOUNT_CHANGE_APP_UNDONE,
        (ChangeOutcome::Undone, AccountChangeKind::MfaDevice) => {
            words::CHECK_ACCOUNT_CHANGE_MFA_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Key) => words::CHECK_ACCOUNT_CHANGE_KEY_UNDONE,
        (ChangeOutcome::Undone, AccountChangeKind::Account) => {
            words::CHECK_ACCOUNT_CHANGE_ACCOUNT_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Trust) => {
            words::CHECK_ACCOUNT_CHANGE_TRUST_UNDONE
        }
        (_, AccountChangeKind::AdminRole) => words::CHECK_ACCOUNT_CHANGE_ROLE_CONFIRM,
        (_, AccountChangeKind::Policy) => words::CHECK_ACCOUNT_CHANGE_POLICY_CONFIRM,
        (_, AccountChangeKind::Password) => words::CHECK_ACCOUNT_CHANGE_PASSWORD_CONFIRM,
        (_, AccountChangeKind::Group) => words::CHECK_ACCOUNT_CHANGE_GROUP_CONFIRM,
        (_, AccountChangeKind::App) => words::CHECK_ACCOUNT_CHANGE_APP_CONFIRM,
        (_, AccountChangeKind::MfaDevice) => words::CHECK_ACCOUNT_CHANGE_MFA_CONFIRM,
        (_, AccountChangeKind::Key) => words::CHECK_ACCOUNT_CHANGE_KEY_CONFIRM,
        (_, AccountChangeKind::Account) => words::CHECK_ACCOUNT_CHANGE_ACCOUNT_CONFIRM,
        (_, AccountChangeKind::Trust) => words::CHECK_ACCOUNT_CHANGE_TRUST_CONFIRM,
    }
}

pub(super) fn describe_account_change(item: &ReadChange<'_>) -> SecurityCaseStepCheckSentence {
    let object = if !item.change.object_name.is_empty() {
        item.change.object_name.as_str()
    } else {
        item.change.object_id.as_str()
    };
    let vals = [
        ("account", item.change.account.as_str()),
        ("object", object),
        ("provider", item.change.provider.as_str()),
    ];
    match item.outcome {
        ChangeOutcome::Still => sentence(
            inline_policy_sentence_of(item.change, item.facts, ChangeOutcome::Still)
                .unwrap_or_else(|| account_change_sentence_of(item.change, ChangeOutcome::Still)),
            vals,
            SentenceExtras {
                mark: Some(StepCheckFactMark::NotDone),
                ..SentenceExtras::default()
            },
        ),
        ChangeOutcome::Undone => {
            let is_gone = item.facts.is_some_and(|f| f.is_account_gone)
                && item.change.kind != AccountChangeKind::Account;
            let tmpl = if is_gone {
                if item.change.subject == AccountChangeSubject::Role {
                    words::CHECK_ACCOUNT_CHANGE_ROLE_GONE
                } else {
                    words::CHECK_ACCOUNT_CHANGE_ACCOUNT_GONE
                }
            } else {
                inline_policy_sentence_of(item.change, item.facts, ChangeOutcome::Undone)
                    .unwrap_or_else(|| {
                        account_change_sentence_of(item.change, ChangeOutcome::Undone)
                    })
            };
            sentence(
                tmpl,
                vals,
                SentenceExtras {
                    mark: Some(StepCheckFactMark::Done),
                    ..SentenceExtras::default()
                },
            )
        }
        ChangeOutcome::Confirm | ChangeOutcome::Failed => sentence(
            inline_policy_sentence_of(item.change, item.facts, ChangeOutcome::Confirm)
                .unwrap_or_else(|| account_change_sentence_of(item.change, ChangeOutcome::Confirm)),
            vals,
            SentenceExtras {
                mark: Some(StepCheckFactMark::Confirm),
                ..SentenceExtras::default()
            },
        ),
    }
}

pub(super) fn describe_role_trust(item: &ReadChange<'_>) -> Option<SecurityCaseStepCheckSentence> {
    let trusted = item.facts.map(|f| f.trusted.as_slice()).unwrap_or(&[]);
    if item.change.subject != AccountChangeSubject::Role
        || trusted.is_empty()
        || !matches!(item.outcome, ChangeOutcome::Still | ChangeOutcome::Confirm)
    {
        return None;
    }
    if trusted.iter().any(|a| a == AWS_EVERY_ACCOUNT) {
        return Some(sentence(
            words::CHECK_ACCOUNT_CHANGE_TRUSTS_EVERY_ACCOUNT,
            [("account", item.change.account.as_str())],
            SentenceExtras {
                mark: Some(StepCheckFactMark::Exposed),
                ..SentenceExtras::default()
            },
        ));
    }
    let vals = [
        ("account", item.change.account.as_str()),
        ("cloudAccount", item.change.cloud_account_id.as_str()),
        ("trusted", trusted[0].as_str()),
    ];
    if trusted.len() == 1 {
        Some(plain_sentence(
            words::CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNT,
            vals,
        ))
    } else {
        Some(sentence(
            words::CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNTS,
            vals,
            SentenceExtras {
                count: Some(trusted.len() as i64),
                ..SentenceExtras::default()
            },
        ))
    }
}

pub(super) fn describe_role_identity_providers(
    item: &ReadChange<'_>,
) -> Vec<SecurityCaseStepCheckSentence> {
    let providers = item.facts.map(|f| f.providers.as_slice()).unwrap_or(&[]);
    if item.change.subject != AccountChangeSubject::Role
        || !matches!(item.outcome, ChangeOutcome::Still | ChangeOutcome::Confirm)
    {
        return Vec::new();
    }
    let ordered: Vec<&AwsTrustedIdentityProvider> = providers
        .iter()
        .filter(|p| is_aws_identity_provider_open(p.reach))
        .chain(
            providers
                .iter()
                .filter(|p| !is_aws_identity_provider_open(p.reach)),
        )
        .take(ROLE_IDENTITY_PROVIDERS_MAX)
        .collect();
    ordered
        .into_iter()
        .map(|provider| match provider.reach {
            AwsIdentityProviderReach::AnyOrganization => sentence(
                words::CHECK_ACCOUNT_CHANGE_PROVIDER_ANY_ORGANIZATION,
                [
                    ("account", item.change.account.as_str()),
                    ("provider", provider.name.as_str()),
                    ("claim", provider.claim.as_str()),
                ],
                SentenceExtras {
                    mark: Some(StepCheckFactMark::Exposed),
                    ..SentenceExtras::default()
                },
            ),
            AwsIdentityProviderReach::Anyone => sentence(
                words::CHECK_ACCOUNT_CHANGE_PROVIDER_ANYONE,
                [
                    ("account", item.change.account.as_str()),
                    ("provider", provider.name.as_str()),
                    ("claim", provider.claim.as_str()),
                ],
                SentenceExtras {
                    mark: Some(StepCheckFactMark::Exposed),
                    ..SentenceExtras::default()
                },
            ),
            AwsIdentityProviderReach::SignedIn => plain_sentence(
                words::CHECK_ACCOUNT_CHANGE_PROVIDER_SAML,
                [
                    ("account", item.change.account.as_str()),
                    ("provider", provider.name.as_str()),
                ],
            ),
            AwsIdentityProviderReach::Limited => {
                let first_val = provider.values.first().map(String::as_str).unwrap_or("");
                if provider.values.len() > 1 {
                    sentence(
                        words::CHECK_ACCOUNT_CHANGE_PROVIDER_HELD_TO_SEVERAL,
                        [
                            ("account", item.change.account.as_str()),
                            ("provider", provider.name.as_str()),
                            ("claim", provider.claim.as_str()),
                            ("value", first_val),
                        ],
                        SentenceExtras {
                            count: Some(provider.values.len() as i64),
                            ..SentenceExtras::default()
                        },
                    )
                } else {
                    plain_sentence(
                        words::CHECK_ACCOUNT_CHANGE_PROVIDER_HELD,
                        [
                            ("account", item.change.account.as_str()),
                            ("provider", provider.name.as_str()),
                            ("claim", provider.claim.as_str()),
                            ("value", first_val),
                        ],
                    )
                }
            }
        })
        .collect()
}

pub(super) fn describe_account_change_lines(
    item: &ReadChange<'_>,
) -> Vec<SecurityCaseStepCheckSentence> {
    let mut lines = vec![describe_account_change(item)];
    if let Some(trust) = describe_role_trust(item) {
        lines.push(trust);
    }
    lines.extend(describe_role_identity_providers(item));
    lines
}

pub(super) fn confirm_reasons(confirms: &[&ReadChange<'_>]) -> Vec<SecurityCaseStepCheckSentence> {
    let mut reasons = Vec::new();
    let mut said: HashSet<String> = HashSet::new();
    let mut once = |key: String,
                    template: &'static str,
                    vals: Vec<(&'static str, String)>,
                    link: Option<ResponseLink>| {
        if said.insert(key) {
            reasons.push(sentence(
                template,
                vals,
                SentenceExtras {
                    mark: Some(StepCheckFactMark::HowToCheck),
                    link,
                    ..SentenceExtras::default()
                },
            ));
        }
    };

    for &item in confirms {
        let provider = item.change.provider.as_str();
        let is_aws = item.change.provider == AccountChangeProvider::Aws;
        let cloud_account = item.change.cloud_account_id.as_str();

        if !item.has_connection {
            if is_aws && !cloud_account.is_empty() {
                once(
                    format!("aws-connection:{cloud_account}"),
                    words::CHECK_ACCOUNT_CHANGES_FACT_AWS_NO_CONNECTION,
                    vec![("cloudAccount", cloud_account.to_string())],
                    Some(ResponseLink::OpenCloudConnection {
                        connection_id: None,
                    }),
                );
            } else {
                once(
                    format!("connection:{provider}"),
                    words::CHECK_ACCOUNT_CHANGES_FACT_NO_CONNECTION,
                    vec![("provider", provider.to_string())],
                    Some(if is_aws {
                        ResponseLink::OpenCloudConnection {
                            connection_id: None,
                        }
                    } else {
                        ResponseLink::OpenSecurityEventConnection {
                            connection_id: None,
                        }
                    }),
                );
            }
        } else if item.facts.and_then(|f| f.reason) == Some(AccountChangeUnknownReason::NotGranted)
        {
            if is_aws {
                let link = ResponseLink::OpenCloudConnection {
                    connection_id: item.reader.map(|r| r.connection_id.clone()),
                };
                if item.reader.is_some_and(|r| r.is_checking) {
                    once(
                        format!("aws-run-again:{cloud_account}"),
                        words::CHECK_ACCOUNT_CHANGES_FACT_AWS_RUN_AGAIN,
                        vec![("cloudAccount", cloud_account.to_string())],
                        Some(link),
                    );
                } else {
                    once(
                        format!("aws-grant:{cloud_account}"),
                        words::CHECK_ACCOUNT_CHANGES_FACT_AWS_NOT_GRANTED,
                        vec![("cloudAccount", cloud_account.to_string())],
                        Some(link),
                    );
                }
            } else if item.change.provider == AccountChangeProvider::GoogleWorkspace {
                once(
                    "google-groups".to_string(),
                    words::CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS_SCOPE,
                    vec![(
                        "scope",
                        GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE.to_string(),
                    )],
                    Some(ResponseLink::OpenSecurityEventConnection {
                        connection_id: item.connection_id.map(str::to_string),
                    }),
                );
            }
        } else if item.facts.and_then(|f| f.reason)
            == Some(AccountChangeUnknownReason::CannotTellWhich)
            && item.change.kind != AccountChangeKind::Trust
            && !is_inline_policy_change(item.change)
        {
            once(
                format!(
                    "which:{}:{}:{}",
                    provider,
                    item.change.subject.as_str(),
                    item.change.account.to_lowercase()
                ),
                words::CHECK_ACCOUNT_CHANGES_FACT_CANNOT_TELL_WHICH,
                vec![
                    ("provider", provider.to_string()),
                    ("account", item.change.account.clone()),
                ],
                None,
            );
        }
    }
    reasons
}

pub(super) fn lines_together(
    facts: Vec<SecurityCaseStepCheckSentence>,
) -> Vec<Vec<SecurityCaseStepCheckSentence>> {
    let mut together: Vec<Vec<SecurityCaseStepCheckSentence>> = Vec::new();
    for fact in facts {
        if is_step_check_fact_mark_under_line(fact.mark) {
            if let Some(last) = together.last_mut() {
                last.push(fact);
                continue;
            }
        }
        together.push(vec![fact]);
    }
    together
}

/// Orders and caps account-change fact lines, keeping role sub-lines together
/// (`orderAccountChangeFacts`).
pub fn order_account_change_facts(
    still: Vec<SecurityCaseStepCheckSentence>,
    confirm: Vec<SecurityCaseStepCheckSentence>,
    how_to_check: Vec<SecurityCaseStepCheckSentence>,
    undone: Vec<SecurityCaseStepCheckSentence>,
) -> Vec<SecurityCaseStepCheckSentence> {
    let mut room = STEP_CHECK_MAX_FACTS;
    let mut take =
        |group: Vec<SecurityCaseStepCheckSentence>| -> Vec<SecurityCaseStepCheckSentence> {
            let mut kept = Vec::new();
            for lines in lines_together(group) {
                if lines.len() > room {
                    break;
                }
                room -= lines.len();
                kept.extend(lines);
            }
            kept
        };
    let still = take(still);
    let how_to_check = take(how_to_check);
    let confirm = take(confirm);
    let undone = take(undone);
    let mut out =
        Vec::with_capacity(still.len() + confirm.len() + how_to_check.len() + undone.len());
    out.extend(still);
    out.extend(confirm);
    out.extend(how_to_check);
    out.extend(undone);
    out
}

pub(super) fn account_change_provider_links(items: &[ReadChange<'_>]) -> Vec<Option<ResponseLink>> {
    let mut links: Vec<ResponseLink> = Vec::new();
    for item in items {
        let Some(facts) = item.facts else {
            continue;
        };
        let Some(url) = facts.url.as_deref().filter(|u| !u.is_empty()) else {
            continue;
        };
        if links.len() >= MAX_PROVIDER_LINKS {
            break;
        }
        let dup = links.iter().any(
            |l| matches!(l, ResponseLink::OpenProvider { url: existing, .. } if existing == url),
        );
        if !dup {
            links.push(ResponseLink::OpenProvider {
                provider: facts.provider.clone(),
                url: url.to_string(),
            });
        }
    }
    links.into_iter().map(Some).collect()
}

/// Pure decision function for `fix:account-changes` (`decideAccountChanges`).
pub fn decide_account_changes(
    changes: &[AccountChange],
    reading: &AccountChangesReading,
    now: DateTime<Utc>,
    target: &StepCheckTarget,
) -> StepCheckResult {
    if changes.is_empty() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_ACCOUNT_CHANGES_NONE_FOUND,
                    Vec::<(&str, &str)>::new(),
                ),
                facts: Vec::new(),
                links: Vec::new(),
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: data_map([("reason", json!("NoChanges")), ("changes", json!(0))]),
            }),
            recheck_in_minutes: None,
        };
    }

    let read: Vec<ReadChange<'_>> = reading
        .answers
        .iter()
        .map(|a: &AccountChangeAnswer| {
            let outcome =
                if a.facts.as_ref().map(|f| f.state) == Some(AccountChangeState::StillThere) {
                    ChangeOutcome::Still
                } else if a.error.as_deref().is_some_and(|e| !e.is_empty()) {
                    ChangeOutcome::Failed
                } else if a.facts.as_ref().map(|f| f.state) == Some(AccountChangeState::Undone) {
                    ChangeOutcome::Undone
                } else {
                    ChangeOutcome::Confirm
                };
            ReadChange {
                change: &a.change,
                outcome,
                facts: a.facts.as_ref(),
                error: a.error.as_deref().unwrap_or(""),
                has_connection: a.has_connection,
                reader: a.reader.as_ref(),
                connection_id: a.connection_id.as_deref(),
            }
        })
        .collect();

    let still: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Still)
        .collect();
    let undone: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Undone)
        .collect();
    let confirm: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Confirm)
        .collect();
    let failed: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Failed)
        .collect();
    let links = account_change_provider_links(&read);
    let counts = data_map([
        ("changes", json!(read.len())),
        ("stillThere", json!(still.len())),
        ("undone", json!(undone.len())),
        ("toConfirm", json!(confirm.len())),
    ]);

    let confirm_lines: Vec<SecurityCaseStepCheckSentence> = confirm
        .iter()
        .flat_map(|item| describe_account_change_lines(item))
        .collect();
    let how_to_check = confirm_reasons(&confirm);
    let undone_lines: Vec<SecurityCaseStepCheckSentence> = undone
        .iter()
        .map(|item| describe_account_change(item))
        .collect();

    if !still.is_empty() {
        let still_lines: Vec<SecurityCaseStepCheckSentence> = still
            .iter()
            .flat_map(|item| describe_account_change_lines(item))
            .collect();
        let facts =
            order_account_change_facts(still_lines, confirm_lines, how_to_check, undone_lines);
        let was_holding = target
            .previous
            .as_ref()
            .is_some_and(|p| p.state.is_holding())
            || is_still_regressed(target);
        if was_holding {
            let regressed_at = if is_still_regressed(target) {
                target
                    .previous
                    .as_ref()
                    .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
            } else {
                None
            }
            .unwrap_or(now);
            let mut data = counts;
            data.insert("regressedAt".to_string(), json!(iso_millis(regressed_at)));
            return StepCheckResult {
                state: SecurityCaseStepCheckState::Regressed,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: sentence(
                        words::CHECK_ACCOUNT_CHANGES_BACK,
                        Vec::<(&str, &str)>::new(),
                        SentenceExtras {
                            count: Some(still.len() as i64),
                            ..SentenceExtras::default()
                        },
                    ),
                    facts,
                    links,
                    docs_path: None,
                    data,
                }),
                recheck_in_minutes: None,
            };
        }
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_ACCOUNT_CHANGES_STILL_THERE,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(still.len() as i64),
                        ..SentenceExtras::default()
                    },
                ),
                facts,
                links,
                docs_path: None,
                data: counts,
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(&first_fail) = failed.first() {
        let mut data = counts;
        data.insert("readFailed".to_string(), json!(true));
        data.insert(
            "provider".to_string(),
            json!(first_fail.change.provider.as_str()),
        );
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_PRODUCT_READ_FAILED,
                    [
                        ("value", first_fail.change.account.as_str()),
                        ("provider", first_fail.change.provider.as_str()),
                    ],
                ),
                facts: failed
                    .iter()
                    .map(|item| {
                        plain_sentence(
                            words::CHECK_PRODUCT_SAID,
                            [
                                ("provider", item.change.provider.as_str()),
                                ("error", item.error),
                            ],
                        )
                    })
                    .collect(),
                links: Vec::new(),
                docs_path: None,
                data,
            }),
            recheck_in_minutes: Some(5),
        };
    }

    if undone.is_empty() {
        let mut data = counts;
        data.insert("reason".to_string(), json!("CannotReadBack"));
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_ACCOUNT_CHANGES_CANNOT_READ,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(confirm.len() as i64),
                        ..SentenceExtras::default()
                    },
                ),
                facts: order_account_change_facts(
                    Vec::new(),
                    confirm_lines,
                    how_to_check,
                    Vec::new(),
                ),
                links,
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data,
            }),
            recheck_in_minutes: None,
        };
    }

    let done_since = target
        .previous
        .as_ref()
        .filter(|p| p.state.is_holding())
        .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "doneSince"))
        .unwrap_or(now);
    let mut data = counts;
    data.insert("doneSince".to_string(), json!(iso_millis(done_since)));
    StepCheckResult {
        state: SecurityCaseStepCheckState::LooksDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: if !confirm.is_empty() {
                sentence(
                    words::CHECK_ACCOUNT_CHANGES_CONFIRM_REST,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(confirm.len() as i64),
                        ..SentenceExtras::default()
                    },
                )
            } else {
                sentence(
                    words::CHECK_ACCOUNT_CHANGES_ALL_UNDONE,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(undone.len() as i64),
                        ..SentenceExtras::default()
                    },
                )
            },
            facts: order_account_change_facts(
                Vec::new(),
                confirm_lines,
                how_to_check,
                undone_lines,
            ),
            links,
            docs_path: (!confirm.is_empty()).then(|| STEP_CHECK_DOCS_PATH.to_string()),
            data,
        }),
        recheck_in_minutes: None,
    }
}

/// `fix:account-changes` step check (`FixAccountChangesStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FixAccountChangesStepCheck;

#[async_trait]
impl StepCheck for FixAccountChangesStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.fix_account_changes
    }

    fn interval_in_minutes(&self) -> i64 {
        60
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let matches = context.security_case.matches.as_ref();
        let Some(matches) = matches.filter(|matches| matches.is_whole()) else {
            return Some(StepCheckResult {
                state: SecurityCaseStepCheckState::CannotTell,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: plain_sentence(
                        words::CHECK_COULD_NOT_CHECK,
                        Vec::<(&str, &str)>::new(),
                    ),
                    facts: Vec::new(),
                    links: Vec::new(),
                    docs_path: None,
                    data: data_map([("readFailed", json!(true))]),
                }),
                recheck_in_minutes: Some(5),
            });
        };
        let kept_events = match context.evidence.read_kept_events().await {
            Ok(e) => e,
            Err(_) => {
                return Some(StepCheckResult {
                    state: SecurityCaseStepCheckState::CannotTell,
                    evidence: evidence_of(EvidenceBuilder {
                        sentence: plain_sentence(
                            words::CHECK_COULD_NOT_CHECK,
                            Vec::<(&str, &str)>::new(),
                        ),
                        facts: Vec::new(),
                        links: Vec::new(),
                        docs_path: None,
                        data: data_map([("readFailed", json!(true))]),
                    }),
                    recheck_in_minutes: Some(5),
                });
            }
        };
        let changes = get_attack_account_changes(Some(matches), &kept_events);
        let reading = if changes.is_empty() {
            AccountChangesReading::default()
        } else {
            match context.evidence.read_account_changes(&changes).await {
                Ok(r) => r,
                Err(_) => {
                    return Some(StepCheckResult {
                        state: SecurityCaseStepCheckState::CannotTell,
                        evidence: evidence_of(EvidenceBuilder {
                            sentence: plain_sentence(
                                words::CHECK_COULD_NOT_CHECK,
                                Vec::<(&str, &str)>::new(),
                            ),
                            facts: Vec::new(),
                            links: Vec::new(),
                            docs_path: None,
                            data: data_map([("readFailed", json!(true))]),
                        }),
                        recheck_in_minutes: Some(5),
                    });
                }
            }
        };
        Some(decide_account_changes(
            &changes,
            &reading,
            context.now,
            context.target,
        ))
    }
}
