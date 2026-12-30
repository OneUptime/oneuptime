//! What On-Call Readiness says to those that cannot reach the incidents domain, which works it
//! out: how pages reach somebody, whether they still do once a notification method of theirs is
//! removed, and whether an on-call policy reaches anybody. The server hands them the one that
//! answers, so that nobody has an answer of their own.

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

/// How pages reach a member of a project: the channels they have a method on, by the names
/// Readiness gives them (`SMS`, `Push`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// Those a page may go to: with a method they verified, or a number that an administrator
    /// added and this server pages all the same.
    pub verified: Vec<String>,
    /// Those of them a page arrives on: the channel is on, and the last pages were delivered.
    pub arriving: Vec<String>,
}

impl Reach {
    /// Whether a page reaches them.
    pub fn is_reached(&self) -> bool {
        !self.arriving.is_empty()
    }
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

    /// How pages reach `user_id`, on a policy or not; `None` for anybody who is no member of
    /// the project, as no page goes to them.
    async fn reach_of(&self, project_id: Uuid, user_id: Uuid) -> Result<Option<Reach>, DbError>;

    /// Whether a page of one of the on-call policies `policies` reaches somebody.
    async fn reaches_somebody(&self, project_id: Uuid, policies: &[Uuid]) -> Result<bool, DbError>;

    /// Clears cached on-call readiness answers for `project_id` (or every project when `None`)
    /// after a notification method, verification status, or server policy changes (#13518, #21210).
    fn clear_readiness_cache(&self, _project_id: Option<&str>) {}
}
