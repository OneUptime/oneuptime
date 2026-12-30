//! A message that did not go out may have been the last that could reach anybody on its level:
//! whoever sent it looks at the level right after, so that nobody waits for people who were never
//! told.

use super::{LiveNotificationDispatcher, LoadedPageRow};
use crate::on_their_way;
use crate::pg::PgOnCallStore;
use crate::policy_runs::undelivered_level::UndeliveredLevels;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

impl LiveNotificationDispatcher {
    /// The on-call store over this dispatcher's database, for whoever moves a run on or answers
    /// its pages.
    pub(crate) fn oncall_store(&self) -> PgOnCallStore {
        let mut store = PgOnCallStore::for_server(
            self.pool.clone(),
            self.encryption_secret.clone(),
            self.previous_encryption_secret.clone(),
            Arc::clone(&self.milestones),
        )
        .with_enterprise_features(Arc::clone(&self.enterprise_features));
        if let Some(feed) = &self.paging_feed {
            store = store.with_paging_feed(feed.clone());
        }
        store
    }

    /// Has the run that each of `pages` belongs to move on to its next level, behind the pages that
    /// are on their way, when nobody is left on its level whom a page can reach
    /// ([`UndeliveredLevels`]). Nothing for a page of no level, and without the cache that says
    /// who pages a level or the feed that tells of it: the job that moves runs on looks too.
    pub(super) fn look_at_levels_of<'a>(&self, pages: impl IntoIterator<Item = &'a LoadedPageRow>) {
        let (Some(cache), Some(feed)) = (&self.cache, &self.paging_feed) else {
            return;
        };
        let runs: BTreeSet<Uuid> = pages
            .into_iter()
            .filter(|page| !page.is_test_page && page.escalation_rule_id.is_some())
            .map(|page| page.execution_log_id)
            .collect();
        if runs.is_empty() {
            return;
        }
        let levels = UndeliveredLevels::new(
            self.pool.clone(),
            Arc::clone(cache),
            Arc::new(self.oncall_store()),
            Arc::new(self.clone()),
            feed.run_message_config(),
        );
        let runs = runs.into_iter().collect();
        on_their_way::after_pages(async move { levels.check_runs(runs).await });
    }
}
