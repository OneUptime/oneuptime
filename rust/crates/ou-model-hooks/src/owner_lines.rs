//! The lines that say who owns a record now, or does not any more: of the records that have
//! channels, and of the resources that have none. Each is kept with its owner ([`OwedLine`]): the
//! job that writes it where this server does not get to it is queued in the transaction that adds
//! the owner, or removes them.

use crate::feed::columns;
use crate::owed_lines::{OwedLine, Says};
use crate::owner_feeds::{id_of, OwnerKind};
use crate::record_entries::RecordFeeds;
use crate::state_changes::in_background;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceInviteReason, WorkspaceRecord};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, OnCreate, OnDelete,
    PgRow, PgService,
};
use std::sync::Arc;
use uuid::Uuid;

/// A table that keeps who owns the records of a kind: their people, or their teams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnersTable {
    /// The kind of record ([`WorkspaceEventType::as_str`]), or the table of a resource
    /// ([`OwnedResource`](crate::owner_feeds::OwnedResource)).
    pub record_type: &'static str,
    /// The column an owner's row names the record by.
    pub record_column: &'static str,
    /// Which owners it keeps.
    pub kind: OwnerKind,
}

impl OwnersTable {
    /// What a write of the owner `row` owes its record's feed: that the owner was added to it, by
    /// whoever the row says created it, or removed from it (`is_removed`); else by whoever `props`
    /// are. None where the row names no owner, record or project.
    fn line(&self, row: &PgRow, is_removed: bool, props: &InteractionProps) -> Option<OwedLine> {
        let project_id = Some(id_of(row, "projectId"))
            .filter(|id| !id.is_empty())
            .or_else(|| props.tenant_id.clone())?;
        let record_id = id_of(row, self.record_column);
        let id = id_of(row, self.kind.column());
        if project_id.is_empty() || record_id.is_empty() || id.is_empty() {
            return None;
        }
        let says = Says::Owner {
            kind: self.kind,
            id,
            is_removed,
        };
        let creator = (!is_removed).then(|| id_of(row, "createdByUserId"));
        let about = (self.record_type, project_id.as_str(), record_id.as_str());
        Some(OwedLine::about(about, says, creator.as_deref(), props))
    }

    /// Has the create of an owner keep the line that tells of it, for [`Self::tell_added`].
    pub fn keep_line(&self, on_create: &mut OnCreate) {
        let CreateBy { data, props, .. } = &on_create.create_by;
        if let Some(line) = self.line(data, false, props) {
            on_create.create_by.writes.push(Arc::new(line.job()));
            on_create.carry_forward = CarryForward::new(line);
        }
    }

    /// Tells of the owner `created`, whose create kept the line. That of an owner whom OneUptime
    /// wrote in a transaction of its own did not.
    pub async fn tell_added(
        &self,
        service: &PgService,
        feeds: &RecordFeeds,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        let line = (on_create.carry_forward.take::<OwedLine>())
            .or_else(|| self.line(created, false, &on_create.create_by.props));
        if let Some(line) = line {
            line.tell(service, feeds).await;
        }
    }

    /// Adds the owner `created` to the channels of its record whose rules add its owners, in the
    /// background.
    pub async fn invite(&self, feeds: &RecordFeeds, created: &PgRow) {
        let Some(record_type) = WorkspaceEventType::from_value(self.record_type) else {
            return;
        };
        let messaging = Arc::clone(&feeds.workspace_messaging);
        let record = WorkspaceRecord::new(
            id_of(created, "projectId"),
            record_type,
            id_of(created, self.record_column),
        );
        let owners = vec![id_of(created, self.kind.column())];
        let kind = self.kind;
        in_background(async move {
            match kind {
                OwnerKind::User => {
                    let reason = WorkspaceInviteReason::Owners;
                    messaging.invite_users(&record, &owners, reason).await;
                }
                OwnerKind::Team => messaging.invite_teams(&record, &owners).await,
            }
        })
        .await;
    }

    /// Holds a delete of owners to the rows it finds now, and has it keep the lines that tell of
    /// them: its [`RemovedOwners`], carried to the end of the delete.
    pub(crate) async fn keep_lines_of_removed(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["_id", "projectId", self.record_column, self.kind.column()]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let removed = self.lines_of_removed(&rows, &mut delete_by);
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(removed),
        ))
    }

    /// Has a delete of the owners `rows` keep the lines that tell of them.
    pub fn lines_of_removed(&self, rows: &[PgRow], delete_by: &mut DeleteBy) -> RemovedOwners {
        let mut lines = Vec::new();
        for row in rows {
            let line = self.line(row, true, &delete_by.props);
            if let (Ok(id), Some(line)) = (Uuid::parse_str(&id_of(row, "_id")), line) {
                delete_by.jobs.push(line.job());
                lines.push((id, line));
            }
        }
        RemovedOwners(lines)
    }
}

/// The lines of the owners that a delete removes, by the ids of their rows.
#[derive(Debug)]
pub struct RemovedOwners(Vec<(Uuid, OwedLine)>);

impl RemovedOwners {
    /// Tells of those that the delete removed, whose rows are `deleted_ids`. Another write removed
    /// the others meanwhile, and tells of them.
    pub async fn tell(&self, service: &PgService, feeds: &RecordFeeds, deleted_ids: &[Uuid]) {
        for (id, line) in &self.0 {
            if deleted_ids.contains(id) {
                line.tell(service, feeds).await;
            } else {
                line.withdraw(service).await;
            }
        }
    }
}
