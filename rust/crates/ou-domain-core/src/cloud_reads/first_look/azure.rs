//! What a test of an Azure connection finds: the subscriptions the app may read, and the
//! resources of the types OneUptime reads in the first of them.

use super::{counted, stopped, FirstLook, MAX_PLACES};
use crate::cloud_costs::records::{ReadBudget, ReadError};
use crate::cloud_reads::azure_read::{
    from_arm, is_budget_spent, list_resources, no_subscription, subscription_not_listed,
    subscriptions, ArmResource,
};
use crate::cloud_savings::azure::sign_in;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings};
use crate::cloud_savings::clouds::Clouds;
use futures::stream::{self, StreamExt};

/// What stopped a call, as the test says it.
fn in_words(error: CloudError) -> CloudError {
    if is_budget_spent(&error) {
        stopped(ReadError::BudgetSpent, "Azure")
    } else {
        error
    }
}

pub(super) async fn look(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    budget: &ReadBudget,
) -> Result<FirstLook, CloudError> {
    let us_government = settings.config_text("cloud").eq_ignore_ascii_case("usgov");
    let management = clouds.endpoints.azure_management(us_government);
    let secret = settings.secret_text("clientSecret");
    let token = sign_in(clouds, settings, us_government).await?;
    let subscriptions = subscriptions(clouds, settings, &management, &token, budget)
        .await
        .map_err(in_words)?;
    if subscriptions.is_empty() {
        return Err(no_subscription());
    }
    let asks: Vec<_> = subscriptions
        .iter()
        .take(MAX_PLACES)
        .map(|subscription| {
            let id = &subscription.id;
            list_resources(clouds, &management, &token, &secret, id, 1, budget)
        })
        .collect();
    let answers: Vec<Result<(Vec<ArmResource>, bool), CloudError>> =
        stream::iter(asks).buffered(MAX_PLACES).collect().await;

    let mut found = FirstLook {
        accounts: subscriptions.iter().map(|sub| sub.name.clone()).collect(),
        account_ids: subscriptions.iter().map(|sub| sub.id.clone()).collect(),
        is_sample: subscriptions.len() > MAX_PLACES,
        ..FirstLook::default()
    };
    let mut listed = 0;
    let mut refused: Vec<(&str, CloudError)> = Vec::new();
    for (subscription, answer) in subscriptions.iter().zip(answers) {
        match answer {
            Ok((resources, has_more)) => {
                listed += 1;
                found.is_sample |= has_more;
                for resource in &resources {
                    if let Some((resource, _)) = from_arm(resource, &subscription.id) {
                        found.add(resource);
                    }
                }
            }
            Err(error) => refused.push((subscription.id.as_str(), in_words(error))),
        }
    }
    let count = found.resource_count();
    let places = counted(listed, "subscription");
    let mut said = vec![if count > 0 {
        let resources = counted(count, "resource");
        format!("Signed in and found {resources} in {places}.")
    } else {
        format!("Signed in, but found no resources OneUptime reads in {places}.")
    }];
    for (id, error) in refused {
        // Nothing was found, and this is why.
        if count == 0 {
            return Err(error);
        }
        said.push(subscription_not_listed(id, &error));
    }
    found.message = said.join(" ");
    Ok(found)
}
