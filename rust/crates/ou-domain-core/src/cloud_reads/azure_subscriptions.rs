//! Which of an Azure connection's subscriptions a listing speaks for (#18820).
//!
//! Azure Resource Graph answers a query over several subscriptions with the resources of those
//! the app may read, and does not say that one is missing. What OneUptime holds of a
//! subscription is only gone when the app can read that subscription, so the ones a connection
//! names are looked up in Azure's own list of what the app can read.

use crate::cloud_savings::cloud::{split_list, ConnectionSettings};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};

/// The subscriptions the last listing named and could not read, in the read state.
const NOT_READ_KEY: &str = "azureSubscriptionsNotRead";
/// The subscriptions whose resources the last listing of them brought, in the read state.
const WITH_RESOURCES_KEY: &str = "azureSubscriptionsWithResources";
/// Subscriptions one warning names before "and N more".
const MAX_NAMED_SUBSCRIPTIONS: usize = 5;

/// A subscription's ID, as two of them are compared.
fn key_of(subscription_id: &str) -> String {
    subscription_id.trim().to_lowercase()
}

/// Whether a subscription in this state is in use: neither disabled nor deleted.
pub fn is_in_use(state: &str) -> bool {
    !state.eq_ignore_ascii_case("disabled") && !state.eq_ignore_ascii_case("deleted")
}

/// The subscriptions a connection names, parted into those on Azure's list of what the app can
/// read (each with its ID, name and state) and those that are not on it.
pub fn part_by_access(
    named: &[String],
    listed: &[(String, String, String)],
) -> (Vec<String>, Vec<String>) {
    let readable: HashSet<String> = listed.iter().map(|(id, _, _)| key_of(id)).collect();
    named
        .iter()
        .cloned()
        .partition(|id| readable.contains(&key_of(id)))
}

/// What a connection says of the subscriptions it names and the app may not read.
pub fn not_read_warning(subscription_ids: &[String]) -> Option<String> {
    let shown = subscription_ids
        .iter()
        .take(MAX_NAMED_SUBSCRIPTIONS)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    match subscription_ids.len() {
        0 => None,
        1 => Some(format!(
            "The app may not read subscription {shown}: nothing new comes from it, and what OneUptime holds of it stays as it is. Give the app the Monitoring Reader role on it, or take it out of Subscriptions."
        )),
        count => {
            let more = match count.saturating_sub(MAX_NAMED_SUBSCRIPTIONS) {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            Some(format!(
                "The app may not read {count} of the subscriptions this connection names ({shown}{more}): nothing new comes from them, and what OneUptime holds of them stays as it is. Give the app the Monitoring Reader role on them, or take them out of Subscriptions."
            ))
        }
    }
}

fn kept_ids(state: &Map<String, Value>, key: &str) -> BTreeSet<String> {
    state
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(key_of)
        .collect()
}

/// Keeps which subscriptions a listing could not read, for the reads until the next one.
pub(super) fn keep_not_read(state: &mut Map<String, Value>, not_read: &[String]) {
    if not_read.is_empty() {
        state.remove(NOT_READ_KEY);
    } else {
        state.insert(NOT_READ_KEY.to_string(), json!(not_read));
    }
}

/// The warning of the last listing, said by every read until the next one: about the
/// subscriptions that the app could not read and the connection still names.
pub(super) fn kept_warning(
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
) -> Option<String> {
    let not_read = kept_ids(state, NOT_READ_KEY);
    let still_named: Vec<String> = split_list(&settings.config_text("subscriptionIds"))
        .into_iter()
        .filter(|id| not_read.contains(&key_of(id)))
        .collect();
    not_read_warning(&still_named)
}

/// The subscriptions, of those a whole listing asked for, that it read in full. One without a
/// single resource counts when Azure has it in use and the listing before brought none of it
/// either: a role that is taken away or given reaches Resource Graph and Azure's list of
/// subscriptions some minutes apart.
pub(super) fn read_in_full(
    state: &mut Map<String, Value>,
    asked: &[String],
    listed: &[(String, String, String)],
    rows: &[Value],
) -> Vec<String> {
    let bringing: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| row.get("subscriptionId").and_then(Value::as_str))
        .map(key_of)
        .filter(|id| !id.is_empty())
        .collect();
    let in_use: HashSet<String> = listed
        .iter()
        .filter(|(_, _, state)| is_in_use(state))
        .map(|(id, _, _)| key_of(id))
        .collect();
    let mut with_resources = kept_ids(state, WITH_RESOURCES_KEY);
    let mut in_full = Vec::new();
    for subscription_id in asked {
        let id = key_of(subscription_id);
        if bringing.contains(&id) || (in_use.contains(&id) && !with_resources.remove(&id)) {
            in_full.push(subscription_id.clone());
        }
    }
    with_resources.extend(bringing);
    state.insert(WITH_RESOURCES_KEY.to_string(), json!(with_resources));
    in_full
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEB: &str = "aaaaaaaa-1111-2222-3333-444444444444";
    const DATA: &str = "bbbbbbbb-1111-2222-3333-444444444444";

    fn listed(id: &str, state: &str) -> (String, String, String) {
        (id.to_string(), String::new(), state.to_string())
    }

    fn row(subscription_id: &str) -> Value {
        json!({ "subscriptionId": subscription_id })
    }

    #[test]
    fn a_named_subscription_is_readable_when_azure_lists_it() {
        let named = vec![WEB.to_uppercase(), DATA.to_string()];
        let (readable, not_read) = part_by_access(&named, &[listed(WEB, "Enabled")]);
        assert_eq!(readable, vec![WEB.to_uppercase()]);
        assert_eq!(not_read, vec![DATA.to_string()]);
        assert_eq!(part_by_access(&named, &[]).1, named);
    }

    #[test]
    fn the_warning_names_the_subscriptions_and_the_role() {
        assert_eq!(not_read_warning(&[]), None);
        assert_eq!(
            not_read_warning(&[DATA.to_string()]),
            Some(format!("The app may not read subscription {DATA}: nothing new comes from it, and what OneUptime holds of it stays as it is. Give the app the Monitoring Reader role on it, or take it out of Subscriptions."))
        );
        let many: Vec<String> = (1..=7).map(|number| format!("s{number}")).collect();
        assert!(not_read_warning(&many).is_some_and(|warning| warning.starts_with(
            "The app may not read 7 of the subscriptions this connection names (s1, s2, s3, s4, s5 and 2 more): "
        )));
    }

    #[test]
    fn the_reads_between_two_listings_say_what_the_last_one_could_not_read() {
        let settings = |ids: &str| ConnectionSettings {
            project_id: uuid::Uuid::nil(),
            connection_id: uuid::Uuid::nil(),
            provider: "azure".to_string(),
            config: Map::from_iter([("subscriptionIds".to_string(), json!(ids))]),
            secrets: Map::new(),
        };
        let both = settings(&format!("{WEB}, {}", DATA.to_uppercase()));
        let mut state = Map::new();
        assert_eq!(kept_warning(&both, &state), None);
        keep_not_read(&mut state, &[DATA.to_string()]);
        assert!(kept_warning(&both, &state)
            .is_some_and(|warning| warning.contains(&DATA.to_uppercase())));
        // Taken out of the connection's subscriptions: nothing left to say.
        assert_eq!(kept_warning(&settings(WEB), &state), None);
        keep_not_read(&mut state, &[]);
        assert_eq!(kept_warning(&both, &state), None);
    }

    #[test]
    fn a_subscription_is_taken_for_empty_when_two_listings_say_so() {
        let asked = [WEB.to_string(), DATA.to_string()];
        let azure = [listed(WEB, "Enabled"), listed(DATA, "Enabled")];
        let mut state = Map::new();
        let both = read_in_full(&mut state, &asked, &azure, &[row(WEB), row(DATA)]);
        assert_eq!(both, asked);

        // Nothing of the second one: it may be empty, or not readable for Resource Graph yet.
        let first = read_in_full(&mut state, &asked, &azure, &[row(WEB)]);
        assert_eq!(first, [WEB.to_string()]);
        let second = read_in_full(&mut state, &asked, &azure, &[row(WEB)]);
        assert_eq!(second, asked);

        // One that never had a resource is empty at once.
        assert_eq!(read_in_full(&mut Map::new(), &asked, &azure, &[]), asked);
    }

    #[test]
    fn a_subscription_that_could_not_be_asked_for_is_still_known_to_have_resources() {
        let asked = [WEB.to_string(), DATA.to_string()];
        let azure = [listed(WEB, "Enabled"), listed(DATA, "Enabled")];
        let mut state = Map::new();
        read_in_full(&mut state, &asked, &azure, &[row(WEB), row(DATA)]);
        // The app has no role on it for a while, then has it again before Resource Graph knows.
        read_in_full(&mut state, &asked[..1], &azure[..1], &[row(WEB)]);
        let again = read_in_full(&mut state, &asked, &azure, &[row(WEB)]);
        assert_eq!(again, [WEB.to_string()]);
    }

    #[test]
    fn a_disabled_subscription_without_an_answer_is_not_taken_for_empty() {
        let asked = [WEB.to_string()];
        let azure = [listed(WEB, "Disabled")];
        let mut state = Map::new();
        assert_eq!(
            read_in_full(&mut state, &asked, &azure, &[row(WEB)]),
            [WEB.to_string()]
        );
        for _ in 0..3 {
            assert!(read_in_full(&mut state, &asked, &azure, &[]).is_empty());
        }
    }
}
