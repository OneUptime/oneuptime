//! What every sender reads and writes beside its own log, in Node's tables, as Node's
//! services read and write them: whether a master admin blocked a project
//! (`ProjectService.isProjectBlocked`), and how an on-call page's notification was sent
//! (`OnCallNotificationStatus.recordSendResult`).

use std::fmt;

use async_trait::async_trait;
use ou_db_pg::DbError;

/// The records every sender reads and writes beside its own log (see the top of this
/// file).
#[async_trait]
pub trait NotificationRecords: Send + Sync + fmt::Debug {
    /// Whether a master admin blocked the project (`Project.isBlocked`, read as root
    /// without hooks): false for a project that is not there, or deleted.
    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, DbError>;

    /// Writes how an on-call page's notification was sent (`recordSendResult`): Sent, or
    /// Error, with `status_message`, while it still says Sending - or holds the stuck
    /// check's verdict - at the version read. Whether it was written.
    async fn record_send_result(
        &self,
        user_on_call_log_timeline_id: &str,
        is_sent: bool,
        status_message: &str,
    ) -> Result<bool, DbError>;
}
