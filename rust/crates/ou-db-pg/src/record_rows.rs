//! Rows of other tables that are written with a record, in the transaction that writes it: once
//! the record is there, so are they, whatever happens to the server next.

use crate::query::CompiledSql;
use crate::service::PgRow;
use ou_schema_ir::PgTableDescriptor;

/// A row a create writes with its record ([`crate::hooks::OnCreate::rows`]), as OneUptime's own.
/// The hooks of its table do not run before it is written, so it holds what they would have filled
/// in; those after the write run as it is announced ([`crate::PgService::announce_create`]).
#[derive(Debug, Clone)]
pub struct RowWithRecord {
    /// The table it goes in.
    pub table: &'static PgTableDescriptor,
    /// The row, with its id once it is written.
    pub data: PgRow,
}

/// The insert of a [`RowWithRecord`].
#[derive(Debug, Clone)]
pub struct RowInsert {
    /// The table it goes in.
    pub table: &'static PgTableDescriptor,
    /// The `INSERT`.
    pub compiled: CompiledSql,
    /// The row, as it is stored.
    pub row: PgRow,
}
