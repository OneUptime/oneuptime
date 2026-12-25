//! What builds or drops people's permission sets once a write changes what they may do, for
//! what cannot hold the `PgAuthResolver` that keeps them: the sign-in routes, below it, and the
//! models' hooks, registered before it is built.

use crate::props::DbError;
use async_trait::async_trait;
use std::fmt;
use std::sync::{Arc, OnceLock};

/// What builds people's permission sets again, or drops them, here and where every server
/// reads them, and tells every server.
#[async_trait]
pub trait PermissionRefresher: Send + Sync {
    /// Builds `user_id`'s permissions again in every project they are a member of, and has
    /// every server read them again (`AccessTokenService.refreshUserAllPermissions`): what
    /// Node does at every sign-in, and for whoever makes a project. A failure is answered.
    async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError>;

    /// Builds `user_id`'s permissions in `project_id` again from their memberships, and has
    /// every server read them again (`TeamMemberService.refreshTokens`): once a membership of
    /// theirs is made, accepted, changed or ended. A failure is answered.
    async fn refresh_permissions_in_project(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<(), DbError>;

    /// Drops the sets of these people (each a person and a project), to be built again at
    /// their next request, and has every server forget its copies
    /// (`AccessTokenService.invalidateUserTenantAccessPermissions`): once a team's permissions
    /// or a custom role change. Never fails.
    async fn forget_permissions_in_projects(&self, members: &[(&str, &str)]);

    /// Drops the sets of everybody in `project_id`, to be built again at their next request, and
    /// has every server forget its copies: once a team's permissions or a custom role changed,
    /// for all who hold them at once, also when they cannot be read. Never fails. A refresher
    /// that keeps no sets has nothing to drop.
    async fn forget_permissions_of_everyone_in(&self, _project_id: &str) {}
}

/// A [`PermissionRefresher`] that hands everything asked of it to the refresher it is filled
/// with ([`relay_to`](Self::relay_to)), for what is built before that refresher is: the app
/// registers the models' hooks before it builds the `PgAuthResolver`. Every clone shares the
/// one fill.
#[derive(Clone, Default)]
pub struct PermissionRefreshRelay {
    refresher: Arc<OnceLock<Arc<dyn PermissionRefresher>>>,
}

impl PermissionRefreshRelay {
    /// A relay not filled yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay: everything asked of it from now on goes to `refresher`. Only the first
    /// fill holds; a second is refused (`false`), and said in the log.
    pub fn relay_to(&self, refresher: Arc<dyn PermissionRefresher>) -> bool {
        let filled = self.refresher.set(refresher).is_ok();
        if !filled {
            tracing::warn!(
                "the permission refresh relay already has its refresher: another is refused"
            );
        }
        filled
    }

    /// Whether the relay is filled.
    pub fn is_filled(&self) -> bool {
        self.refresher.get().is_some()
    }
}

impl fmt::Debug for PermissionRefreshRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PermissionRefreshRelay")
            .field("filled", &self.is_filled())
            .finish()
    }
}

/// What is said when people's permissions change before the relay is filled: nothing is built
/// or dropped, and what is kept of them is served until it runs out.
const NOT_FILLED: &str = "people's permissions changed before this server could build them again: what is kept of them is served until it runs out";

/// Each of these hands what is asked to the refresher the relay is filled with, and answers
/// what it answers. Before the fill nothing is built or dropped: it is said in the log, and the
/// write that changed the permissions stands.
#[async_trait]
impl PermissionRefresher for PermissionRefreshRelay {
    async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError> {
        match self.refresher.get() {
            Some(refresher) => refresher.refresh_all_permissions(user_id).await,
            None => {
                tracing::warn!(user_id, "{NOT_FILLED}");
                Ok(())
            }
        }
    }

    async fn refresh_permissions_in_project(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<(), DbError> {
        match self.refresher.get() {
            Some(refresher) => {
                refresher
                    .refresh_permissions_in_project(user_id, project_id)
                    .await
            }
            None => {
                tracing::warn!(user_id, project_id, "{NOT_FILLED}");
                Ok(())
            }
        }
    }

    async fn forget_permissions_in_projects(&self, members: &[(&str, &str)]) {
        match self.refresher.get() {
            Some(refresher) => refresher.forget_permissions_in_projects(members).await,
            None => tracing::warn!(?members, "{NOT_FILLED}"),
        }
    }

    async fn forget_permissions_of_everyone_in(&self, project_id: &str) {
        match self.refresher.get() {
            Some(refresher) => {
                refresher
                    .forget_permissions_of_everyone_in(project_id)
                    .await
            }
            None => tracing::warn!(project_id, "{NOT_FILLED}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What it was asked, in order; refusing every refresh when told to.
    #[derive(Default)]
    struct Asked {
        asked: Mutex<Vec<String>>,
        refused: Option<String>,
    }

    impl Asked {
        fn answer(&self, asked: String) -> Result<(), DbError> {
            self.asked.lock().push(asked);
            match &self.refused {
                Some(why) => Err(DbError::Database(why.clone())),
                None => Ok(()),
            }
        }
    }

    #[async_trait]
    impl PermissionRefresher for Asked {
        async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError> {
            self.answer(format!("all of {user_id}"))
        }

        async fn refresh_permissions_in_project(
            &self,
            user_id: &str,
            project_id: &str,
        ) -> Result<(), DbError> {
            self.answer(format!("{user_id} in {project_id}"))
        }

        async fn forget_permissions_in_projects(&self, members: &[(&str, &str)]) {
            self.asked.lock().push(format!("forget {members:?}"));
        }

        async fn forget_permissions_of_everyone_in(&self, project_id: &str) {
            self.asked
                .lock()
                .push(format!("forget all in {project_id}"));
        }
    }

    /// One that keeps no sets.
    struct KeepsNone;

    #[async_trait]
    impl PermissionRefresher for KeepsNone {
        async fn refresh_all_permissions(&self, _user_id: &str) -> Result<(), DbError> {
            Ok(())
        }

        async fn refresh_permissions_in_project(
            &self,
            _user_id: &str,
            _project_id: &str,
        ) -> Result<(), DbError> {
            Ok(())
        }

        async fn forget_permissions_in_projects(&self, _members: &[(&str, &str)]) {}
    }

    #[tokio::test]
    async fn before_its_fill_nothing_is_built_or_dropped_and_nothing_fails() -> TestResult {
        let relay = PermissionRefreshRelay::new();
        assert!(!relay.is_filled());
        relay.refresh_all_permissions("ada").await?;
        relay.refresh_permissions_in_project("ada", "acme").await?;
        relay
            .forget_permissions_in_projects(&[("ada", "acme")])
            .await;
        relay.forget_permissions_of_everyone_in("acme").await;
        assert_eq!(
            format!("{relay:?}"),
            "PermissionRefreshRelay { filled: false }"
        );
        // One that keeps no sets has nothing to drop.
        assert!(relay.relay_to(Arc::new(KeepsNone)));
        relay.forget_permissions_of_everyone_in("acme").await;
        Ok(())
    }

    #[tokio::test]
    async fn once_filled_every_clone_hands_on_what_is_asked_and_answers_its_answer() -> TestResult {
        let relay = PermissionRefreshRelay::new();
        let clone = relay.clone();
        let asked = Arc::new(Asked::default());
        assert!(relay.relay_to(asked.clone()));
        assert!(clone.is_filled());
        clone.refresh_all_permissions("ada").await?;
        relay.refresh_permissions_in_project("bo", "acme").await?;
        clone
            .forget_permissions_in_projects(&[("ada", "acme"), ("bo", "initech")])
            .await;
        clone.forget_permissions_of_everyone_in("acme").await;
        assert_eq!(
            *asked.asked.lock(),
            vec![
                "all of ada".to_string(),
                "bo in acme".to_string(),
                r#"forget [("ada", "acme"), ("bo", "initech")]"#.to_string(),
                "forget all in acme".to_string(),
            ]
        );
        assert_eq!(
            format!("{clone:?}"),
            "PermissionRefreshRelay { filled: true }"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_refresh_is_answered_through_the_relay() -> TestResult {
        let relay = PermissionRefreshRelay::default();
        let refusing = Arc::new(Asked {
            refused: Some("the database did not answer".to_string()),
            ..Asked::default()
        });
        relay.relay_to(refusing);
        let refused = |answer: Result<(), DbError>| matches!(answer, Err(DbError::Database(why)) if why == "the database did not answer");
        assert!(refused(relay.refresh_all_permissions("ada").await));
        assert!(refused(
            relay.refresh_permissions_in_project("ada", "acme").await
        ));
        Ok(())
    }

    #[tokio::test]
    async fn only_the_first_fill_holds() -> TestResult {
        let relay = PermissionRefreshRelay::new();
        let first = Arc::new(Asked::default());
        let second = Arc::new(Asked::default());
        assert!(relay.relay_to(first.clone()));
        assert!(!relay.relay_to(second.clone()));
        relay.refresh_all_permissions("ada").await?;
        assert_eq!(first.asked.lock().len(), 1);
        assert!(second.asked.lock().is_empty());
        Ok(())
    }
}
