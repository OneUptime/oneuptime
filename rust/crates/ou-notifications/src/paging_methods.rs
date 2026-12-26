//! What the core domain asks the incidents domain before a notification method is removed:
//! whether its person can still be paged without it, as On-Call Readiness works it out. Neither
//! domain can reach the other, so the server hands the one to the other.

use std::fmt;

use async_trait::async_trait;
use ou_db_pg::DbError;
use serde::Serialize;
use uuid::Uuid;

/// Whether a page reaches somebody once a method of theirs is removed (Node's
/// `PostDeletionReachability`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Reachability {
    /// It does, on a channel that no setting of the project turns off.
    Reachable,
    /// It does, but only on channels that the project can turn off.
    DependsOnProjectSettings,
    /// It does not any more: they have no method left, or only ones whose last pages were not
    /// delivered.
    NotReachable,
    /// It does not any more: what could reach them is on channels that are switched off, in the
    /// project or on the server.
    ChannelsSwitchedOff,
    /// It did not before either.
    AlreadyNotReachable,
    /// Nothing can say: they have no readiness.
    Unknown,
}

/// What pages somebody once a method of theirs is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodsLeft {
    /// How many methods a page may go to then.
    pub count: usize,
    pub reachability: Reachability,
}

/// The incidents domain's On-Call Readiness.
#[async_trait]
pub trait PagingMethods: Send + Sync + fmt::Debug {
    /// What pages `user_id` in the project without the method `method_id`; `None` for somebody
    /// without an account.
    async fn left_without(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        method_id: Uuid,
    ) -> Result<Option<MethodsLeft>, DbError>;
}
