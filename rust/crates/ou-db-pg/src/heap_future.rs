//! Futures built in a frame of their own and kept on the heap (#15108).
//!
//! An unoptimized build keeps a stack slot for every temporary of a function, and the poll of an
//! async fn keeps one for the future of each call it awaits, built there before it moves into the
//! function's own state. A write's pipeline awaits many large futures, and a create's hooks create
//! and update other records inside it - a grouping rule's episode, its members, owners and state
//! timeline - so the poll frames of one write add up: one level of a create took several hundred
//! KB, and a grouping rule's write more than the 2 MiB a tokio worker thread or a test thread
//! holds.
//!
//! [`boxed`] builds a future in a frame of its own, which is gone once it returns, and hands back
//! a pointer to it on the heap: the poll that awaits it keeps a pointer for it, and a future that
//! holds it is that much smaller.
//!
//! The writes and reads of `PgService` hand back such a pointer themselves (`BoxFuture`), so no
//! caller has to box them. As async fns they would hold what they are given twice in the future of
//! whoever awaits them, once as it came and once where it goes, though all they await is boxed.

use std::future::Future;
use std::pin::Pin;

/// `make`'s future, built in a frame of its own and kept on the heap (see the module).
#[inline(never)]
pub fn boxed<F: Future>(make: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(make())
}

#[cfg(test)]
mod tests {
    use std::mem::size_of_val;
    use std::sync::Arc;

    use futures::future::BoxFuture;
    use serde_json::Map;
    use uuid::Uuid;

    use super::*;
    use crate::hooks::{CreateBy, DeleteBy, UpdateBy};
    use crate::metadata::find_table;
    use crate::props::InteractionProps;
    use crate::service::{InMemoryPgExecutor, PgRow, PgService, PgServiceConfig};

    async fn large() -> usize {
        let held = [7_u8; 16 * 1024];
        std::future::ready(()).await;
        held.iter().map(|byte| usize::from(*byte)).sum()
    }

    async fn awaits_inline() -> usize {
        large().await
    }

    async fn awaits_boxed() -> usize {
        boxed(large).await
    }

    #[tokio::test]
    async fn a_boxed_future_does_what_it_did_and_is_held_by_a_pointer() {
        assert_eq!(awaits_boxed().await, 7 * 16 * 1024);
        assert_eq!(awaits_inline().await, awaits_boxed().await);
        // The future that awaits it holds a pointer, where one awaiting it inline holds it all.
        assert!(size_of_val(&awaits_inline()) > 16 * 1024);
        assert!(size_of_val(&awaits_boxed()) < 64);
    }

    /// The service's writes and reads are pointers, whatever they are given and their pipelines
    /// await (#15108): a hook that creates, updates or reads records inside a write keeps no more
    /// of its stack for each, and a grouping rule's write nests several.
    #[test]
    fn the_service_s_writes_and_reads_are_pointers() -> Result<(), Box<dyn std::error::Error>> {
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let table = find_table("Incident").ok_or("no such table")?;
        let props = InteractionProps::root();
        let id = Uuid::nil();
        let sizes = [
            (
                "create",
                size_of_val(&service.create(table, PgRow::new(), &props, Vec::new())),
            ),
            (
                "create_with",
                size_of_val(
                    &service.create_with(table, CreateBy::new(PgRow::new(), props.clone())),
                ),
            ),
            (
                "announce_create",
                size_of_val(&service.announce_create(
                    table,
                    id,
                    CreateBy::new(PgRow::new(), props.clone()),
                )),
            ),
            (
                "go_on_with_create",
                size_of_val(&service.go_on_with_create(
                    table,
                    id,
                    CreateBy::new(PgRow::new(), props.clone()),
                    serde_json::Value::Null,
                )),
            ),
            (
                "finish_create",
                size_of_val(&service.finish_create(
                    table,
                    id,
                    CreateBy::new(PgRow::new(), props.clone()),
                    serde_json::Value::Null,
                )),
            ),
            (
                "update_one_by_id",
                size_of_val(&service.update_one_by_id(table, id, PgRow::new(), None, &props)),
            ),
            (
                "update_one_by",
                size_of_val(&service.update_one_by(table, Map::new(), PgRow::new(), &props)),
            ),
            (
                "update_by",
                size_of_val(
                    &service.update_by(table, UpdateBy::by_id(id, PgRow::new(), props.clone())),
                ),
            ),
            (
                "find_by",
                size_of_val(&service.find_by(table, Map::new(), None, None, 0, 1, &props, false)),
            ),
            (
                "find_one_by_id",
                size_of_val(&service.find_one_by_id(table, id, None, &props)),
            ),
            (
                "count_by",
                size_of_val(&service.count_by(table, Map::new(), None, &props, false)),
            ),
            (
                "delete_one_by_id",
                size_of_val(&service.delete_one_by_id(table, id, false, &props)),
            ),
            (
                "delete_by",
                size_of_val(&service.delete_by(table, DeleteBy::by_id(id, props.clone()))),
            ),
        ];
        let pointer = size_of::<BoxFuture<'_, ()>>();
        let larger: Vec<(&str, usize)> = sizes
            .into_iter()
            .filter(|(_, size)| *size > pointer)
            .collect();
        assert!(larger.is_empty(), "in bytes: {larger:?}");
        Ok(())
    }
}
