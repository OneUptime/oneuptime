//! What a read can tell of each of its connection's accounts, kept in the read state for the
//! clean-up of cloud resources (#18849, [`AccountReads`]): what could not be read is not gone.

use super::aws_read::CloudReadResult;
use super::lanes::InventoryLaneOutcome;
use crate::cloud_costs::{aws, gcp};
use crate::cloud_savings::cloud::{split_list, ConnectionSettings};
use chrono::{DateTime, Duration, Utc};
use ou_telemetry::discovery::cloud_account_reads::{account_reads_of, put_account_reads};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// How long an account the connection left is remembered: longer than any resource of it waits
/// for the clean-up.
const LEFT_ACCOUNTS_KEPT: Duration = Duration::days(400);

fn key_of(account_id: &str) -> String {
    account_id.trim().to_lowercase()
}

/// The accounts a connection reads, as its settings or its organization name them. None when
/// neither names them all: an Azure connection without subscriptions reads those its app may
/// read, and one that is missing there may be one the app may no longer read.
fn accounts_it_reads(
    provider: &str,
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    read: &CloudReadResult,
) -> Option<HashSet<String>> {
    let of_organization = |members: Vec<(String, String)>| -> Option<Vec<String>> {
        let total = state
            .get("organizationAccountCount")
            .and_then(Value::as_u64)?;
        let is_all = usize::try_from(total).is_ok_and(|total| total <= members.len());
        is_all.then(|| members.into_iter().map(|(id, _)| id).collect())
    };
    let named: Vec<String> = match provider {
        "azure" => split_list(&settings.config_text("subscriptionIds")),
        "gcp" if gcp::is_organization(settings) => {
            of_organization(gcp::organization_projects(state))?
        }
        "gcp" => gcp::named_projects(settings),
        _ if aws::is_organization(settings) => of_organization(aws::organization_accounts(state))?,
        _ => read.accounts.clone(),
    };
    let named: HashSet<String> = named.iter().map(|id| key_of(id)).collect();
    (!named.is_empty()).then_some(named)
}

/// Keeps what this read can tell of each account. Only what was read moves on: an account that
/// was refused, or that the read did not get to, keeps what was known of it.
pub fn keep(
    state: &mut Map<String, Value>,
    provider: &str,
    settings: &ConnectionSettings,
    read: &CloudReadResult,
    inventory: &InventoryLaneOutcome,
    now: DateTime<Utc>,
) -> Result<(), serde_json::Error> {
    let mut accounts = account_reads_of(state);
    for account_id in &read.accounts_read {
        let account = accounts.entry(key_of(account_id)).or_default();
        account.metrics_read(now);
    }
    for listed in inventory.accounts.iter().filter(|listed| listed.complete) {
        let account = accounts.entry(key_of(&listed.account_id)).or_default();
        account.listed(now, &listed.types_not_listed);
    }
    if let Some(its_accounts) = accounts_it_reads(provider, settings, state, read) {
        for (account_id, account) in &mut accounts {
            if its_accounts.contains(account_id) {
                account.left_at = None;
            } else {
                account.left_at.get_or_insert(now);
            }
        }
    }
    accounts.retain(|_, account| {
        account
            .left_at
            .is_none_or(|left_at| now - left_at <= LEFT_ACCOUNTS_KEPT)
    });
    put_account_reads(state, &accounts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_reads::inventory::InventoryAccount;
    use ou_telemetry::discovery::cloud_account_reads::AccountReads;
    use serde_json::json;
    use std::collections::BTreeMap;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const WEB: &str = "aaaaaaaa-1111-2222-3333-444444444444";
    const DATA: &str = "bbbbbbbb-1111-2222-3333-444444444444";

    fn day(day: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::days(20_000 + day)
    }

    fn settings(provider: &str, config: Value) -> ConnectionSettings {
        ConnectionSettings {
            project_id: uuid::Uuid::nil(),
            connection_id: uuid::Uuid::nil(),
            provider: provider.to_string(),
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: Map::new(),
        }
    }

    /// A read that got an answer for `read`, and listed `listed` to the end.
    fn went(read: &[&str], listed: &[&str]) -> (CloudReadResult, InventoryLaneOutcome) {
        let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| id.to_string()).collect() };
        let listed = ids(listed).into_iter().map(|account_id| InventoryAccount {
            account_id,
            complete: true,
            ..InventoryAccount::default()
        });
        let refused = InventoryAccount {
            account_id: "refused".to_string(),
            ..InventoryAccount::default()
        };
        (
            CloudReadResult {
                accounts: ids(read),
                accounts_read: ids(read),
                ..CloudReadResult::default()
            },
            InventoryLaneOutcome {
                accounts: listed.chain([refused]).collect(),
                ..InventoryLaneOutcome::default()
            },
        )
    }

    /// What is known after reads on the days given, each of the accounts it read and listed.
    fn known_after(
        provider: &str,
        config: Value,
        state: Value,
        reads: &[(i64, &[&str])],
    ) -> Result<BTreeMap<String, AccountReads>, Box<dyn std::error::Error>> {
        let settings = settings(provider, config);
        let mut state = state.as_object().cloned().unwrap_or_default();
        for (at, accounts) in reads {
            let (read, inventory) = went(accounts, accounts);
            keep(&mut state, provider, &settings, &read, &inventory, day(*at))?;
        }
        Ok(account_reads_of(&state))
    }

    #[test]
    fn only_what_was_read_moves_on() -> TestResult {
        let named = json!({ "subscriptionIds": format!("{WEB}, {}", DATA.to_uppercase()) });
        let known = known_after("azure", named, json!({}), &[(1, &[WEB, DATA]), (2, &[WEB])])?;
        assert_eq!(known.len(), 2);
        assert_eq!(known[WEB].listed_at, Some(day(2)));
        assert_eq!(known[WEB].read_since, Some(day(1)));
        assert_eq!(known[DATA].listed_at, Some(day(1)));
        assert_eq!(known[DATA].read_at, Some(day(1)));
        assert_eq!(known[DATA].left_at, None);
        Ok(())
    }

    #[test]
    fn a_subscription_missing_from_what_the_app_may_read_is_not_one_taken_out() -> TestResult {
        let reads: &[(i64, &[&str])] = &[(1, &[WEB, DATA]), (2, &[WEB])];
        let all = known_after("azure", json!({}), json!({}), reads)?;
        assert_eq!(all[DATA].left_at, None);
        // One the connection names no more is.
        let one = known_after("azure", json!({ "subscriptionIds": WEB }), json!({}), reads)?;
        assert_eq!((one[WEB].left_at, one[DATA].left_at), (None, Some(day(1))));
        Ok(())
    }

    #[test]
    fn an_organization_says_which_accounts_it_has() -> TestResult {
        let organization = json!({ "readScope": "organization", "authMethod": "aws-role" });
        let of = |count: u64| {
            json!({
                "organizationAccounts": [{ "id": "111", "name": "Main" }],
                "organizationAccountCount": count,
            })
        };
        let reads: &[(i64, &[&str])] = &[(1, &["111", "222"]), (2, &["111"])];
        let known = known_after("aws", organization.clone(), of(1), reads)?;
        assert_eq!(known["222"].left_at, Some(day(1)));
        // One with more accounts than are read does not say it of the others.
        let known = known_after("aws", organization, of(80), reads)?;
        assert_eq!(known["222"].left_at, None);
        // A connection to one account reads the one it signs in to.
        let known = known_after("aws", json!({}), json!({}), &[(1, &["111"]), (2, &["222"])])?;
        assert_eq!(known["111"].left_at, Some(day(2)));
        assert_eq!(known["222"].left_at, None);
        Ok(())
    }

    #[test]
    fn an_account_that_is_read_again_was_not_left() -> TestResult {
        let named = json!({ "projectIds": "web" });
        let reads: &[(i64, &[&str])] = &[(1, &["web", "data"])];
        let left = known_after("gcp", named, json!({}), reads)?;
        assert_eq!(left["data"].left_at, Some(day(1)));
        let state = json!({ "accountReads": left });
        let both = json!({ "projectIds": "web, data" });
        let again = known_after("gcp", both, state.clone(), &[(3, &["web"])])?;
        assert_eq!(again["data"].left_at, None);
        // Long after nothing is kept of it.
        let one = json!({ "projectIds": "web" });
        let later = known_after("gcp", one, state, &[(402, &["web"])])?;
        assert_eq!(later.keys().collect::<Vec<_>>(), ["web"]);
        Ok(())
    }
}
