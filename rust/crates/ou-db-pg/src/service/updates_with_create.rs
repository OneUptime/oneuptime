//! The updates that a create writes in its own transaction ([`OnCreate::updates`]): the record and
//! all of them are written, or nothing is. The checks and the hooks of each run where they run in
//! an update of its own: those before the write before the record is written, those after it once
//! both are.

use super::write::UpdateToWrite;
use super::*;
use crate::heap_future::boxed;
use crate::hooks::{FailedStatement, HookContext, ModelHooks, OnUpdate, UpdateBy};
use crate::props::DbError;
use ou_schema_ir::PgTableDescriptor;
use std::borrow::Cow;

/// One of the updates that go with a create, checked and ready to write.
pub(super) struct UpdateWithCreate<'a> {
    ctx: HookContext<'a>,
    /// The hooks of its table, which hear of a failure whatever its props say.
    hooks: Option<&'a dyn ModelHooks>,
    on_update: OnUpdate,
    to_write: UpdateToWrite<'static>,
    /// The rows it writes, each by its own statement, in the order of its rows.
    pub(super) statements: Vec<UpdateExecRequest>,
}

impl PgService {
    /// Runs what comes before the write of each of the updates that go with a create. One that is
    /// refused refuses the create; one without a row to write is left out.
    pub(super) async fn begin_updates_with_create(
        &self,
        updates: Vec<(&'static PgTableDescriptor, UpdateBy)>,
    ) -> Result<Vec<UpdateWithCreate<'_>>, DbError> {
        let mut begun = Vec::with_capacity(updates.len());
        for (table, update_by) in updates {
            let ctx = HookContext {
                service: self,
                table,
            };
            let hooks = self.hooks_for(table.table_name);
            let mut handed_back = None;
            let ready =
                boxed(|| self.begin_update_with_create(ctx, hooks, update_by, &mut handed_back));
            match (ready.await, handed_back) {
                (Ok(Some((to_write, statements))), Some(on_update)) => {
                    begun.push(UpdateWithCreate {
                        ctx,
                        hooks,
                        on_update,
                        to_write,
                        statements,
                    });
                }
                (Ok(_), _) => {}
                (Err(error), mut handed_back) => {
                    if let Some(hooks) = hooks {
                        let step = FailedStatement::AROUND_WRITE;
                        hooks
                            .on_update_error(ctx, &error, handed_back.as_mut(), step)
                            .await;
                    }
                    Self::tell_updates_failed(begun, &error, FailedStatement::AROUND_WRITE).await;
                    return Err(error);
                }
            }
        }
        Ok(begun)
    }

    async fn begin_update_with_create(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        update_by: UpdateBy,
        handed_back: &mut Option<OnUpdate>,
    ) -> Result<Option<(UpdateToWrite<'static>, Vec<UpdateExecRequest>)>, DbError> {
        let hooks = hooks.filter(|_| !update_by.props.ignore_hooks);
        let checked = boxed(|| self.check_update(ctx, hooks, update_by, handed_back)).await?;
        let Some(checked) = checked else {
            return Ok(None);
        };
        let written = checked.entry_writes.by_entry(&checked.on_update.update_by);
        let written = Cow::Owned(written.into_owned());
        let mut to_write =
            boxed(|| self.prepare_update(ctx.table, &checked.branches, written)).await?;
        to_write.files_let_go = checked.files_let_go;
        let statements = to_write
            .rows
            .iter()
            .map(|row| to_write.request(row))
            .collect::<Result<Vec<_>, DbError>>()?;
        Ok(Some((to_write, statements)))
    }

    /// Tells the hooks of the updates of a create that failed that nothing of them is written.
    pub(super) async fn tell_updates_failed(
        updates: Vec<UpdateWithCreate<'_>>,
        error: &DbError,
        statement: FailedStatement,
    ) {
        for mut update in updates {
            if let Some(hooks) = update.hooks {
                hooks
                    .on_update_error(update.ctx, error, Some(&mut update.on_update), statement)
                    .await;
            }
        }
    }

    /// Does what follows the updates of a create once they are written: `written` holds how many
    /// rows each of their statements wrote. What fails is logged: the record and the updates are
    /// saved, and what else follows on them is not kept from it.
    pub(super) async fn finish_updates_with_create(
        &self,
        updates: Vec<UpdateWithCreate<'_>>,
        written: Vec<u64>,
    ) {
        let mut written = written.into_iter();
        for update in updates {
            let UpdateWithCreate {
                ctx,
                hooks,
                mut on_update,
                mut to_write,
                statements,
            } = update;
            let rows = std::mem::take(&mut to_write.rows);
            for (row, statement) in rows.into_iter().zip(statements) {
                if written.next().is_some_and(|written| written > 0) {
                    self.note_row_written(&mut to_write, row, &statement.patch)
                        .await;
                }
            }
            let updated_ids = boxed(|| self.tell_of_update(to_write)).await;
            let Some(hooks) = hooks.filter(|_| !on_update.update_by.props.ignore_hooks) else {
                continue;
            };
            let followed = hooks.on_update_success(ctx, &mut on_update, &updated_ids);
            if let Err(error) = followed.await {
                tracing::error!(
                    table = ctx.table.table_name,
                    %error,
                    "what follows on an update that was written with a new record failed"
                );
                let step = FailedStatement::AROUND_WRITE;
                hooks
                    .on_update_error(ctx, &error, Some(&mut on_update), step)
                    .await;
            }
        }
    }
}
