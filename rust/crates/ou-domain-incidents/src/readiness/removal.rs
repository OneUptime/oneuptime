//! Whether somebody can still be paged once a notification method of theirs is removed
//! (`UserNotificationRuleService.resolveReachability`): what an administrator reads before
//! removing it. It is worked out from their readiness, so that the two never disagree.

use super::{assess, Methods, ReadinessFacts, Status};
use crate::state::{DomainError, OnCallStore, ProjectReadinessSettings, ReadinessMethodRecord};
use async_trait::async_trait;
use ou_db_pg::DbError;
use ou_notifications::paging_methods::{MethodsLeft, PagingMethods, Reachability};
use std::sync::Arc;
use uuid::Uuid;

/// The channels that a project turns on and off in its settings.
const PROJECT_CHANNELS: [&str; 4] = ["SMS", "Call", "WhatsApp", "Telegram"];

/// [`PagingMethods`] by the readiness that `store` keeps.
#[derive(Debug, Clone)]
pub struct DomainPagingMethods {
    store: Arc<dyn OnCallStore>,
}

impl DomainPagingMethods {
    pub fn new(store: Arc<dyn OnCallStore>) -> Self {
        Self { store }
    }

    async fn find(
        &self,
        project_id: &str,
        user_id: String,
        method_id: &str,
    ) -> Result<Option<MethodsLeft>, DomainError> {
        let people = self.store.readiness_facts(project_id, &[user_id]).await?;
        let Some(person) = people.into_iter().next() else {
            return Ok(None);
        };
        let settings = self
            .store
            .get_project_readiness_settings(project_id)
            .await?;
        Ok(Some(left_without(person, &settings, method_id)))
    }
}

#[async_trait]
impl PagingMethods for DomainPagingMethods {
    async fn left_without(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        method_id: Uuid,
    ) -> Result<Option<MethodsLeft>, DbError> {
        self.find(
            &project_id.to_string(),
            user_id.to_string(),
            &method_id.to_string(),
        )
        .await
        .map_err(|error| DbError::Database(error.to_string()))
    }
}

/// What pages `person` without the method `removed`.
fn left_without(
    mut person: ReadinessFacts,
    settings: &ProjectReadinessSettings,
    removed: &str,
) -> MethodsLeft {
    let was_reachable =
        assess(&person, settings, Vec::new(), Vec::new()).status != Status::NotReachable;
    person
        .profile
        .methods
        .retain(|method| method.method_id != removed);
    let left = Methods::of(&person, settings);
    // One whose last pages did not arrive reaches nobody, whichever channel it is on. Node took
    // an address that bounces for one that no setting turns off.
    let arrives =
        |method: &&ReadinessMethodRecord| !person.undelivered.contains_key(&method.method_id);
    let reaching: Vec<&str> = left
        .usable
        .iter()
        .copied()
        .filter(arrives)
        .map(|method| method.method_type.as_str())
        .collect();
    let reachability = if !was_reachable {
        Reachability::AlreadyNotReachable
    } else if reaching
        .iter()
        .any(|channel| !PROJECT_CHANNELS.contains(channel))
    {
        Reachability::Reachable
    } else if !reaching.is_empty() {
        Reachability::DependsOnProjectSettings
    } else if left.verified.iter().any(arrives) {
        Reachability::ChannelsSwitchedOff
    } else {
        Reachability::NotReachable
    };
    MethodsLeft {
        count: left.verified.len(),
        reachability,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UserReadinessProfile;
    use Reachability::{
        AlreadyNotReachable, ChannelsSwitchedOff, DependsOnProjectSettings, NotReachable, Reachable,
    };

    /// A member with a method on each of these channels, whose name is its id: verified, but for
    /// one marked `?`, and with its last pages not delivered when it is marked `!`.
    fn member(methods: &[&str]) -> ReadinessFacts {
        let mut person = ReadinessFacts::default();
        let mut records = Vec::new();
        for method in methods {
            let channel = method.trim_end_matches(['?', '!']).to_string();
            if method.ends_with('!') {
                person.undelivered.insert(channel.clone(), Vec::new());
            }
            records.push(ReadinessMethodRecord {
                method_id: channel.clone(),
                method_type: channel,
                masked_identifier: String::new(),
                is_verified: !method.ends_with('?'),
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: method.ends_with('!'),
            });
        }
        person.profile = UserReadinessProfile {
            methods: records,
            ..UserReadinessProfile::default()
        };
        person
    }

    #[test]
    fn the_methods_left_are_judged_as_readiness_judges_them() {
        let on = ProjectReadinessSettings::default();
        let without_push = ProjectReadinessSettings {
            is_push_turned_off_on_server: true,
            ..on
        };
        let without_calls = ProjectReadinessSettings {
            enable_call_notifications: false,
            ..on
        };
        let cases: [(&ProjectReadinessSettings, &[&str], usize, Reachability); 15] = [
            // The first method is the one that is removed.
            (&on, &["Email"], 0, NotReachable),
            (&on, &["Email", "SMS?"], 0, NotReachable),
            (&on, &["SMS", "Email!"], 1, NotReachable),
            (&on, &["Email", "SMS!", "WhatsApp!"], 2, NotReachable),
            (&on, &["Email!", "SMS"], 1, DependsOnProjectSettings),
            (&on, &["Push", "Email!", "SMS"], 2, DependsOnProjectSettings),
            (&on, &["Email", "Custom Channel"], 1, Reachable),
            (&on, &["SMS?", "Webhook"], 1, Reachable),
            (&on, &["SMS!", "Email!"], 1, AlreadyNotReachable),
            // What is off reaches nobody.
            (&without_push, &["Email", "Push"], 1, ChannelsSwitchedOff),
            (&without_calls, &["Email", "Call"], 1, ChannelsSwitchedOff),
            (
                &without_calls,
                &["Email", "Call", "SMS!"],
                2,
                ChannelsSwitchedOff,
            ),
            (
                &without_calls,
                &["Email", "Call", "SMS"],
                2,
                DependsOnProjectSettings,
            ),
            (&without_calls, &["Email", "Call!"], 1, NotReachable),
            (&without_calls, &["Call", "Email!"], 1, AlreadyNotReachable),
        ];
        for (settings, methods, count, reachability) in cases {
            let left = left_without(
                member(methods),
                settings,
                methods[0].trim_end_matches(['?', '!']),
            );
            let expected = MethodsLeft {
                count,
                reachability,
            };
            assert_eq!(left, expected, "{methods:?}");
        }
    }
}
