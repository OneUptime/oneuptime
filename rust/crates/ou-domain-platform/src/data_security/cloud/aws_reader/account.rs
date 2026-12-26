//! AWS IAM access/credential-report readers and top-level account orchestrator.

use super::s3::read_s3;
use super::stores::read_region;
use super::*;
use crate::data_security::access::{is_access_unused, level, AccessEntry};
use crate::data_security::cloud::aws_iam::{
    build_iam_access_entries, read_authorization_details, read_credential_report,
    CredentialReportUse, IamAuthorization, IamIdentity, IamIdentityKind, IamStoreTarget,
    IAM_GRANTS, IAM_PAGE_SIZE, IAM_READ_STORE_KINDS, MAX_IAM_ENTRIES_PER_STORE, MAX_IAM_PAGES,
};
use crate::data_security::cloud::aws_policy::is_account_id;
use crate::data_security::cloud::{
    fact_any_of, found_or_unknown, note_read_in_part, principal_type, set_fact, set_string_list,
    shorten, unique_in_order, unique_sorted, CloudDataSecurityReadResult,
    DEFAULT_MAX_DURATION_SECS, DEFAULT_MAX_REQUESTS, MAX_WARNINGS,
};
use crate::data_security::discovery::CloudStoreRead;
use crate::data_security::posture::ACCESS;
use crate::data_security::response::aws::is_aws_region;
use base64::Engine as _;
use chrono::SecondsFormat;
use futures::stream::{self, StreamExt};
use ou_domain_core::cloud_costs::aws::list_organization_accounts;
use ou_domain_core::cloud_costs::records::{
    organization_limit_warning, ReadBudget, ReadError, CLOUD_MAX_ORGANIZATION_ACCOUNTS,
};
use ou_domain_core::cloud_savings::aws::{
    caller_identity, is_organization, sign_in, sts_region, AwsKeys,
};
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::xml::read_tag;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::Mutex;

// ---------------------------------------------------------------------
// IAM Access & Credential Report
// ---------------------------------------------------------------------

/// What lists the account's identities and policies.
const IAM_LISTING_ACTION: &str = "iam:GetAccountAuthorizationDetails";

/// The account's identities and policies, and in words what is missing of them.
pub(super) async fn read_iam_authorization(
    ctx: &AccountContext<'_>,
) -> Result<Answer<(IamAuthorization, Vec<String>)>, CallErr> {
    let listed = ctx
        .attempt(IAM_LISTING_ACTION, || async {
            let mut pages = Vec::new();
            let mut marker = String::new();
            for _ in 0..MAX_IAM_PAGES {
                let mut fields: Vec<(&str, String)> = vec![
                    ("Action", "GetAccountAuthorizationDetails".to_string()),
                    ("MaxItems", IAM_PAGE_SIZE.to_string()),
                ];
                let filter_keys = [
                    "Filter.member.1",
                    "Filter.member.2",
                    "Filter.member.3",
                    "Filter.member.4",
                    "Filter.member.5",
                ];
                for (key, val) in filter_keys.iter().zip(IAM_LISTING_FILTERS.iter()) {
                    fields.push((key, (*val).to_string()));
                }
                if !marker.is_empty() {
                    fields.push(("Marker", marker.clone()));
                }
                let text = ctx
                    .iam_call(&fields, "identity and policy list request", true)
                    .await?;
                let next = read_tag(&text, "Marker");
                let truncated = read_tag(&text, "IsTruncated").eq_ignore_ascii_case("true");
                pages.push(text);
                if !truncated || next.is_empty() || next == marker {
                    return Ok((pages, true));
                }
                marker = next;
            }
            Ok((pages, false))
        })
        .await?;

    let (pages, complete) = match listed {
        Ok(listed) => listed,
        Err(unread) => return Ok(Err(unread)),
    };

    let auth = read_authorization_details(&pages, ctx.now, complete);
    let mut missing = Vec::new();
    if !auth.complete {
        missing.push(
            "The account has more identities and policies than one read lists: the access of the ones listed first was read."
                .to_string(),
        );
    }
    if !auth.unread_policy_arns.is_empty() {
        let count = auth.unread_policy_arns.len();
        let sample = auth
            .unread_policy_arns
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        missing.push(format!(
            "IAM did not return the documents of {count} attached managed {} ({sample}): what they grant is not counted.",
            if count == 1 { "policy" } else { "policies" }
        ));
    }
    for line in &missing {
        ctx.notes.note(line.clone()).await;
    }
    Ok(Ok((auth, missing)))
}

pub(super) async fn read_user_uses(
    ctx: &AccountContext<'_>,
) -> Result<Option<HashMap<String, CredentialReportUse>>, CallErr> {
    let ready = ctx
        .attempt("iam:GenerateCredentialReport", || async {
            for tries in 0..CREDENTIAL_REPORT_ATTEMPTS {
                let text = ctx
                    .iam_call(
                        &[("Action", "GenerateCredentialReport".to_string())],
                        "credential report request",
                        true,
                    )
                    .await?;
                if read_tag(&text, "State").eq_ignore_ascii_case("COMPLETE") {
                    return Ok(true);
                }
                if tries + 1 < CREDENTIAL_REPORT_ATTEMPTS && ctx.credential_report_wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(ctx.credential_report_wait_ms)).await;
                }
            }
            Ok(false)
        })
        .await?;

    if !matches!(ready, Ok(true)) {
        return Ok(None);
    }

    let report = ctx
        .attempt("iam:GetCredentialReport", || async {
            let text = ctx
                .iam_call(
                    &[("Action", "GetCredentialReport".to_string())],
                    "credential report download",
                    true,
                )
                .await?;
            let encoded = read_tag(&text, "Content");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .unwrap_or_default();
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        })
        .await?;

    // A report that names no user is no answer: it is asked for only where there are some.
    Ok(report
        .ok()
        .map(|csv| read_credential_report(&csv, ctx.now))
        .filter(|uses| !uses.is_empty()))
}

pub(super) fn account_of_principal(principal: &str) -> &str {
    if is_account_id(principal) {
        return principal;
    }
    let account = principal.split(':').nth(4).unwrap_or("");
    if is_account_id(account) {
        account
    } else {
        ""
    }
}

/// Says on a store whether IAM lets anybody from outside reach it, beside what the rest of its
/// configuration says: yes when `entries` name somebody, and no only when all that IAM grants
/// could be read.
fn say_who_iam_lets_in(store: &mut CloudStoreRead, entries: &[AccessEntry], is_whole: bool) {
    let open = |writes: bool| {
        entries
            .iter()
            .any(|entry| entry.is_public && (!writes || entry.access_level != level::READ))
    };
    for (fact, is_open) in [("publicRead", open(false)), ("publicWrite", open(true))] {
        let by_the_rest = match store.posture.get(fact) {
            None => Some(false),
            Some(known) => known.as_bool(),
        };
        let by_iam = if is_open {
            Some(true)
        } else {
            is_whole.then_some(false)
        };
        set_fact(
            &mut store.posture,
            fact,
            fact_any_of(&[by_the_rest, by_iam]),
        );
    }

    let known = store.posture.get("sharedWithExternal");
    let is_rest_known = known.is_none_or(|names| !names.is_null());
    let mut outside: Vec<String> = known
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    outside.extend(
        entries
            .iter()
            .filter(|entry| entry.is_external && !entry.is_public)
            .map(|entry| {
                let account = account_of_principal(&entry.principal);
                if account.is_empty() {
                    entry.principal.clone()
                } else {
                    account.to_string()
                }
            }),
    );
    set_string_list(
        &mut store.posture,
        "sharedWithExternal",
        found_or_unknown(unique_sorted(outside), is_whole && is_rest_known),
    );
}

/// Notes on a store that not all that IAM grants could be read, and why.
fn say_iam_is_unread(store: &mut CloudStoreRead, why: &[String]) {
    store.unread_access.add(&IAM_GRANTS);
    for line in why {
        add_store_warning(store, line.clone());
    }
}

pub(super) async fn read_iam_access(
    ctx: &AccountContext<'_>,
    stores: &mut [CloudStoreRead],
) -> Result<(), CallErr> {
    let targets: Vec<IamStoreTarget> = stores
        .iter()
        .filter(|s| IAM_READ_STORE_KINDS.contains(&s.kind))
        .map(|s| IamStoreTarget {
            kind: s.kind,
            arn: s.provider_resource_id.clone(),
        })
        .collect();
    if targets.is_empty() {
        return Ok(());
    }

    let (auth, missing) = match read_iam_authorization(ctx).await? {
        Ok(read) => read,
        Err(unread) => {
            let why = [ctx.notes.describe(&unread, IAM_LISTING_ACTION)];
            for store in stores
                .iter_mut()
                .filter(|store| IAM_READ_STORE_KINDS.contains(&store.kind))
            {
                say_who_iam_lets_in(store, &[], false);
                say_iam_is_unread(store, &why);
                store.unread_access.uses_of = vec![principal_type::USER, principal_type::ROLE];
            }
            return Ok(());
        }
    };
    let has_users = auth
        .identities
        .iter()
        .any(|id| id.kind == IamIdentityKind::User);
    let user_uses = if has_users {
        read_user_uses(ctx).await?
    } else {
        None
    };

    let access_map = build_iam_access_entries(
        &auth,
        &targets,
        |acc| ctx.internal.contains(acc),
        user_uses.as_ref(),
        ctx.now,
    );
    let identities: HashMap<&str, &IamIdentity> = auth
        .identities
        .iter()
        .map(|id| (id.arn.as_str(), id))
        .collect();

    for store in stores.iter_mut() {
        for entry in &mut store.access {
            if entry.last_used_at.is_some() {
                continue;
            }
            let Some(identity) = identities.get(entry.principal.as_str()) else {
                continue;
            };
            let user_use = if identity.kind == IamIdentityKind::User {
                user_uses.as_ref().and_then(|m| m.get(&identity.arn))
            } else {
                None
            };
            let last_used_at = if identity.kind == IamIdentityKind::User {
                user_use.and_then(|u| u.last_used_at)
            } else {
                identity.last_used_at
            };
            let has_no_recorded_use = if identity.kind == IamIdentityKind::User {
                user_use.is_some_and(|u| u.has_no_recorded_use)
            } else {
                identity.has_no_recorded_use
            };
            entry.last_used_at = last_used_at;
            entry.is_unused = match last_used_at {
                Some(ts) => is_access_unused(ts, ctx.now),
                None => has_no_recorded_use,
            };
        }

        let Some(found) = access_map.get(&store.provider_resource_id) else {
            continue;
        };
        for entry in &found.entries {
            add_access(store, entry.clone());
        }
        say_who_iam_lets_in(store, &found.entries, missing.is_empty());
        if !missing.is_empty() {
            say_iam_is_unread(store, &missing);
        }
        if has_users && user_uses.is_none() {
            store.unread_access.uses_of = vec![principal_type::USER];
        }
        if found.left_out > 0 {
            note_read_in_part(&mut store.posture, ACCESS);
            add_store_warning(
                store,
                format!(
                    "{} more {} it through IAM: the {MAX_IAM_ENTRIES_PER_STORE} with the most access are listed.",
                    found.left_out,
                    if found.left_out == 1 {
                        "identity reaches"
                    } else {
                        "identities reach"
                    }
                ),
            );
        }

        if let Some(open) = found.entries.iter().find(|entry| entry.is_public) {
            let reason = format!(
                "Any AWS account can assume a role whose IAM policy reaches it ({})",
                open.granted_via
            );
            let combined = match store.posture.get("publicReason").and_then(Value::as_str) {
                Some(existing) if !existing.is_empty() => {
                    let trimmed = existing.strip_suffix('.').unwrap_or(existing);
                    format!("{trimmed}; {reason}.")
                }
                _ => format!("{reason}."),
            };
            store
                .posture
                .insert("publicReason".to_string(), Value::String(combined));
        }
    }
    Ok(())
}

pub(super) async fn read_account(ctx: &AccountContext<'_>) -> Result<Vec<CloudStoreRead>, CallErr> {
    let mut stores = read_s3(ctx).await?;
    let regions = ctx.regions.clone();
    let outcomes: Vec<(String, Result<Vec<CloudStoreRead>, CallErr>)> = stream::iter(regions)
        .map(|region| async move {
            let res = read_region(ctx, &region).await;
            (region, res)
        })
        .buffer_unordered(REGION_CONCURRENCY)
        .collect()
        .await;

    let mut not_enabled = Vec::new();
    for (region, outcome) in outcomes {
        match outcome {
            Ok(region_stores) => stores.extend(region_stores),
            Err(CallErr::BudgetSpent) => {
                ctx.notes.mark_budget_spent().await;
            }
            Err(err) => {
                if err.is_authentication() {
                    if region == ctx.home_region {
                        return Err(err);
                    }
                    if !ctx.reached.lock().await.contains(&region) {
                        not_enabled.push(region);
                        continue;
                    }
                }
                ctx.notes.mark_incomplete().await;
                ctx.notes
                    .note(format!(
                        "Could not read the data stores in {region}: {}",
                        err.message()
                    ))
                    .await;
            }
        }
    }

    if ctx.regions_named && !not_enabled.is_empty() {
        ctx.notes
            .note(format!(
                "Could not read {}: the Region is not enabled for the account.",
                not_enabled.join(", ")
            ))
            .await;
    }

    read_iam_access(ctx, &mut stores).await?;
    Ok(stores)
}

pub(super) fn clean_regions(regions: &[String]) -> Vec<String> {
    unique_in_order(
        regions
            .iter()
            .map(|r| r.trim().to_lowercase())
            .filter(|r| is_aws_region(r)),
    )
}

pub(super) fn configured_regions(settings: &ConnectionSettings) -> Vec<String> {
    match settings.config.get("regions") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) struct AccountToRead {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) credentials: Option<AwsKeys>,
}

/// Reads every data store of an AWS connection's accounts for Data Security
/// (`readAwsDataSecurity`).
pub async fn read_aws_data_security(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    options: AwsDataSecurityReadOptions<'_>,
) -> Result<CloudDataSecurityReadResult, CloudError> {
    let default_budget = ReadBudget::new(
        DEFAULT_MAX_REQUESTS,
        Duration::from_secs(DEFAULT_MAX_DURATION_SECS),
    );
    let budget = options.budget.unwrap_or(&default_budget);

    let named = match options.regions.as_deref() {
        Some(list) if !list.is_empty() => clean_regions(list),
        _ => clean_regions(&configured_regions(settings)),
    };
    let home_region = if named.is_empty() {
        sts_region(settings).to_string()
    } else {
        named[0].clone()
    };
    let is_org = is_organization(settings);
    let scope = get_aws_read_account_scope(settings, options.account_ids.as_deref());

    let own_call = sign_in(clouds, settings, &home_region, "").await?;
    let subject = own_call.subject();
    let own_keys = own_call.keys().clone();

    let mut result = CloudDataSecurityReadResult {
        stores: Vec::new(),
        warnings: Vec::new(),
        complete: true,
    };
    let mut accounts: Vec<AccountToRead> = Vec::new();
    let mut not_listed: Option<(bool, String)> = None;

    if is_org {
        match list_organization_accounts(clouds, &own_keys, &home_region, budget).await {
            Ok(listed) => {
                if let Some(too_many) = organization_limit_warning(listed.len(), "accounts") {
                    if scope.is_none() {
                        result.warnings.push(too_many);
                        result.complete = false;
                    }
                }
                for (id, name) in listed.into_iter().take(CLOUD_MAX_ORGANIZATION_ACCOUNTS) {
                    accounts.push(AccountToRead {
                        id,
                        name,
                        credentials: None,
                    });
                }
            }
            Err(ReadError::BudgetSpent) => {
                result.complete = false;
                result.warnings.push(
                    "The read reached its limit for this run before every data store was read."
                        .to_string(),
                );
                return Ok(result);
            }
            Err(ReadError::Cloud(err)) => {
                if err.kind == FailureKind::Authentication {
                    return Err(err);
                }
                result.complete = false;
                not_listed = Some((err.kind == FailureKind::Permission, shorten(&err.message)));
            }
        }
    }

    if accounts.is_empty() {
        if !budget.take() {
            result.complete = false;
            result.warnings.push(
                "The read reached its limit for this run before every data store was read."
                    .to_string(),
            );
            return Ok(result);
        }
        let identity = caller_identity(clouds, &own_keys, &home_region).await?;
        accounts.push(AccountToRead {
            id: identity.account,
            name: String::new(),
            credentials: Some(own_keys),
        });
    }

    let internal: HashSet<String> = options
        .connected_account_ids
        .into_iter()
        .chain(accounts.iter().map(|a| a.id.clone()))
        .map(|a| a.trim().to_string())
        .filter(|a| is_account_id(a))
        .collect();

    let to_read: Vec<AccountToRead> = if let Some(ref scope_ids) = scope {
        accounts
            .into_iter()
            .filter(|a| scope_ids.contains(&a.id.trim().to_string()))
            .collect()
    } else {
        accounts
    };

    if let Some((is_refused, reason)) = not_listed {
        let instead = if !to_read.is_empty() {
            "only the management account was read"
        } else {
            "the accounts whose changes made this read due were not read"
        };
        result.warnings.push(if is_refused {
            format!(
                "{subject} may not call organizations:ListAccounts: {instead}. Run the setup command again to allow it."
            )
        } else {
            format!("Could not list the organization's accounts ({reason}): {instead}.")
        });
    }

    let read_at = options.now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let partition = aws_partition(&home_region);
    let account_regions: Vec<String> = if named.is_empty() {
        AWS_DEFAULT_REGIONS
            .iter()
            .map(|r| (*r).to_string())
            .collect()
    } else {
        named.clone()
    };
    let wait_ms = options
        .credential_report_wait_ms
        .unwrap_or(CREDENTIAL_REPORT_WAIT_MS);

    for account in to_read {
        let label = if account.name.is_empty() {
            account.id.clone()
        } else {
            account.name.clone()
        };
        if budget.is_spent() {
            result.complete = false;
            result.warnings.push(
                "The read reached its limit for this run before every data store was read."
                    .to_string(),
            );
            break;
        }

        let credentials = match account.credentials {
            Some(keys) => keys,
            None => match sign_in(clouds, settings, &home_region, &account.id).await {
                Ok(call) => call.keys().clone(),
                Err(err) => {
                    result.complete = false;
                    let msg = if matches!(
                        err.kind,
                        FailureKind::Authentication | FailureKind::Permission
                    ) {
                        format!(
                            "Could not sign in to {label} ({}): its role is not there yet, or does not trust this OneUptime. The setup command's StackSet adds it to every account.",
                            account.id
                        )
                    } else {
                        format!(
                            "Could not read {label} ({}): {}",
                            account.id,
                            shorten(&err.message)
                        )
                    };
                    result.warnings.push(msg);
                    continue;
                }
            },
        };

        let ctx = AccountContext {
            clouds,
            account_id: account.id.clone(),
            partition,
            home_region: home_region.clone(),
            read_at: read_at.clone(),
            now: options.now,
            credentials,
            budget,
            internal: internal.clone(),
            regions: account_regions.clone(),
            regions_named: !named.is_empty(),
            notes: AccountNotes::new(subject),
            managed_keys: Mutex::new(HashMap::new()),
            reached: Mutex::new(HashSet::new()),
            credential_report_wait_ms: wait_ms,
        };

        match read_account(&ctx).await {
            Ok(stores) => result.stores.extend(stores),
            Err(CallErr::Cloud(err)) => {
                if !is_org {
                    return Err(err);
                }
                result.complete = false;
                result.warnings.push(format!(
                    "Could not read {label} ({}): {}",
                    account.id,
                    shorten(&err.message)
                ));
                continue;
            }
            Err(CallErr::BudgetSpent) => {
                ctx.notes.mark_budget_spent().await;
            }
        }

        let (account_warnings, account_complete) = ctx.notes.finish().await;
        let prefix = if is_org {
            format!("{label}: ")
        } else {
            String::new()
        };
        for w in account_warnings {
            result.warnings.push(format!("{prefix}{w}"));
        }
        if !account_complete {
            result.complete = false;
        }
    }

    result.warnings = unique_in_order(result.warnings)
        .into_iter()
        .take(MAX_WARNINGS)
        .collect();
    Ok(result)
}
