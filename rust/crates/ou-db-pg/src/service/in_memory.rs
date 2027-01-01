//! Deterministic in-memory `PgExecutor` (`InMemoryPgExecutor`) for unit and integration tests.

use super::*;
use crate::labelled_references::LabelJoin;
use crate::metadata::{
    find_link_table_relation, find_relation, target_table_of, OwnerTableRegistry,
};
use crate::pending_invitee_profiles::{self, MembershipRecord, ProfileReader, WithheldProfile};
use crate::props::{DbError, InteractionProps};
use crate::query::{
    compile_m2m_batch_read, extract_uuid, extract_wildcard_patterns, glob_to_like_pattern,
    sanitize_retired_query, searched_text, unwrap_typed_wire_scalar, CompiledSql, ScopePredicate,
    ScopedQueryBranch, SortDirection, SortItem, COUNT_BY_GROUP_MAX_GROUPS,
};
use crate::record_memory::bytes_of;
use crate::record_privacy::{
    relation_conditions, PrivateRecordCondition, PrivateRecordKind, RecordReach, WriteReach,
};
use crate::record_rows::RowInsert;
use crate::related_columns::filter_conditions;
use crate::writes_with_record::WritesWithRecord;
use async_trait::async_trait;
use chrono::Utc;
use ou_schema_ir::PgTableDescriptor;
use ou_wire::ObjectType;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// 6b. Full-Featured InMemoryPgExecutor for Deterministic Testing
// ============================================================================

#[derive(Debug, Default)]
pub(super) struct InMemoryState {
    pub(super) tables: HashMap<String, Vec<PgRow>>,
    pub(super) m2m: HashMap<String, Vec<(Uuid, Uuid)>>,
    pub(super) executed_sql: Vec<CompiledSql>,
    next_error: Option<PgDriverErrorInfo>,
    next_write_error: Option<PgDriverErrorInfo>,
    unique_columns: HashMap<String, Vec<Vec<String>>>,
    enforce_required_fields: bool,
}

/// Deterministic in-memory `PgExecutor` implementing tables, M2M join tables, owner tables,
/// SQL query logging, simulated SQLSTATE injection, sorting, pagination, and grouping.
#[derive(Debug, Default)]
pub struct InMemoryPgExecutor {
    pub(super) state: Mutex<InMemoryState>,
}

impl InMemoryPgExecutor {
    /// Creates an empty in-memory Postgres database.
    pub fn new() -> Self {
        Self::default()
    }

    /// Seeds a raw row directly into `table_name`.
    pub fn seed_row(&self, table_name: &str, row: PgRow) {
        self.state
            .lock()
            .tables
            .entry(table_name.to_string())
            .or_default()
            .push(row);
    }

    /// Seeds a many-to-many join link `(src_id, dst_id)` into `join_table`.
    pub fn seed_m2m(&self, join_table: &str, src_id: Uuid, dst_id: Uuid) {
        let mut guard = self.state.lock();
        let entry = guard.m2m.entry(join_table.to_string()).or_default();
        if !entry.contains(&(src_id, dst_id)) {
            entry.push((src_id, dst_id));
        }
    }

    /// Registers a simulated unique constraint on `table_name` over `cols`.
    pub fn add_unique_constraint(&self, table_name: &str, cols: Vec<String>) {
        self.state
            .lock()
            .unique_columns
            .entry(table_name.to_string())
            .or_default()
            .push(cols);
    }

    /// Injects a one-shot simulated PostgreSQL driver error for the next write/read call.
    pub fn inject_next_driver_error(&self, err: PgDriverErrorInfo) {
        self.state.lock().next_error = Some(err);
    }

    /// Injects a one-shot simulated PostgreSQL driver error for the next write, whatever is read
    /// before it.
    pub fn inject_next_write_error(&self, err: PgDriverErrorInfo) {
        self.state.lock().next_write_error = Some(err);
    }

    /// Enables or disables required-field pre-insert validation (`check_required_fields`).
    pub fn set_enforce_required_fields(&self, enforce: bool) {
        self.state.lock().enforce_required_fields = enforce;
    }

    /// Returns all `CompiledSql` statements recorded since creation.
    pub fn recorded_sql(&self) -> Vec<CompiledSql> {
        self.state.lock().executed_sql.clone()
    }

    /// Returns a snapshot of all rows currently stored in `table_name`.
    pub fn all_rows(&self, table_name: &str) -> Vec<PgRow> {
        self.state
            .lock()
            .tables
            .get(table_name)
            .cloned()
            .unwrap_or_default()
    }

    fn take_injected_error(state: &mut InMemoryState, table_name: &str) -> Result<(), DbError> {
        if let Some(err) = state.next_error.take() {
            return Err(PostgresErrorTranslator::translate(&err, Some(table_name)));
        }
        Ok(())
    }

    fn take_injected_write_error(
        state: &mut InMemoryState,
        table_name: &str,
    ) -> Result<(), DbError> {
        let of_a_write = state.next_write_error.take();
        state.next_error = state.next_error.take().or(of_a_write);
        Self::take_injected_error(state, table_name)
    }

    fn insert_row(state: &mut InMemoryState, req: &InsertExecRequest) -> Result<(), DbError> {
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_write_error(state, req.table.table_name)?;
        Self::check_unique(state, req.table.table_name, &req.row, None)?;

        state
            .tables
            .entry(req.table.table_name.to_string())
            .or_default()
            .push(req.row.clone());

        if let Some(src_id) = req.row.get("_id").and_then(|v| extract_uuid(v).ok()) {
            for m2m in &req.m2m_writes {
                let entry = state.m2m.entry(m2m.join_table.clone()).or_default();
                for &dst in &m2m.target_ids {
                    if !entry.contains(&(src_id, dst)) {
                        entry.push((src_id, dst));
                    }
                }
            }
        }

        Ok(())
    }

    fn update_rows(state: &mut InMemoryState, req: &UpdateExecRequest) -> Result<u64, DbError> {
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_write_error(state, req.table.table_name)?;

        let matching_indices: Vec<usize> = state
            .tables
            .get(req.table.table_name)
            .map(|rows| {
                rows.iter()
                    .enumerate()
                    .filter(|(_, r)| {
                        eval_branches(state, req.table, r, &req.branches, &req.props, false)
                    })
                    .map(|(idx, _)| idx)
                    .collect()
            })
            .unwrap_or_default();

        if matching_indices.is_empty() {
            return Ok(0);
        }

        let now_str = Utc::now().to_rfc3339();
        let mut updated_ids = Vec::new();
        for &idx in &matching_indices {
            if let Some(existing) = state
                .tables
                .get(req.table.table_name)
                .and_then(|rows| rows.get(idx))
                .cloned()
            {
                let mut candidate = existing;
                for (k, v) in &req.patch {
                    candidate.insert(k.clone(), v.clone());
                }
                let sid = candidate
                    .get("_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                Self::check_unique(state, req.table.table_name, &candidate, sid.as_deref())?;
            }
        }

        if let Some(rows) = state.tables.get_mut(req.table.table_name) {
            for &idx in &matching_indices {
                if let Some(row) = rows.get_mut(idx) {
                    // Without what the database works out itself, which counts as changed.
                    let mut before = PgRow::new();
                    for (k, v) in &req.patch {
                        let was = row.insert(k.clone(), v.clone());
                        before.insert(k.clone(), was.unwrap_or(Value::Null));
                    }
                    if let Some(awaited) = &req.awaited {
                        awaited.note(&before, row);
                    }
                    row.insert("updatedAt".to_string(), Value::String(now_str.clone()));
                    let next_ver = row.get("version").and_then(Value::as_i64).unwrap_or(1) + 1;
                    row.insert("version".to_string(), json!(next_ver));
                    if let Some(u) = row.get("_id").and_then(|v| extract_uuid(v).ok()) {
                        updated_ids.push(u);
                    }
                }
            }
        }

        // Whole-list replacements from `data`
        for rep in &req.m2m_replacements {
            let entry = state.m2m.entry(rep.join_table.clone()).or_default();
            entry.retain(|(s, _)| !updated_ids.contains(s));
            for &src in &updated_ids {
                for &dst in &rep.target_ids {
                    if !entry.contains(&(src, dst)) {
                        entry.push((src, dst));
                    }
                }
            }
        }

        // Incremental ListChanges (`addToList` / `removeFromList`)
        if let Some(changes) = &req.list_changes {
            for (rel_name, change) in changes {
                if let Some(rel) = find_relation(req.table, rel_name) {
                    if let Some(jt) = rel.join_table {
                        let entry = state.m2m.entry(jt.to_string()).or_default();
                        for &src in &updated_ids {
                            entry.retain(|(s, d)| !(*s == src && change.remove.contains(d)));
                            for &dst in &change.add {
                                if !entry.contains(&(src, dst)) {
                                    entry.push((src, dst));
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(matching_indices.len() as u64)
    }

    fn check_unique(
        state: &InMemoryState,
        table_name: &str,
        candidate: &PgRow,
        skip_id: Option<&str>,
    ) -> Result<(), DbError> {
        let Some(constraints) = state.unique_columns.get(table_name) else {
            return Ok(());
        };
        let Some(existing_rows) = state.tables.get(table_name) else {
            return Ok(());
        };
        for cols in constraints {
            for row in existing_rows {
                if row.get("deletedAt").is_some_and(|v| !v.is_null()) {
                    continue;
                }
                if let Some(sid) = skip_id {
                    if row.get("_id").and_then(Value::as_str) == Some(sid) {
                        continue;
                    }
                }
                let all_match = cols.iter().all(|c| {
                    matches!((row.get(c), candidate.get(c)), (Some(a), Some(b)) if !a.is_null() && a == b)
                });
                if all_match {
                    let quoted_cols: Vec<String> =
                        cols.iter().map(|c| format!("\"{c}\"")).collect();
                    let info = PgDriverErrorInfo {
                        code: Some("23505".to_string()),
                        message: "duplicate key value violates unique constraint".to_string(),
                        detail: Some(format!(
                            "Key ({})=(REDACTED) already exists.",
                            quoted_cols.join(", ")
                        )),
                        table: Some(table_name.to_string()),
                        constraint: Some(format!("uq_{table_name}_{}", cols.join("_"))),
                    };
                    return Err(PostgresErrorTranslator::translate(&info, Some(table_name)));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn eval_branches(
    state: &InMemoryState,
    table: &PgTableDescriptor,
    row: &PgRow,
    branches: &[ScopedQueryBranch],
    props: &InteractionProps,
    include_deleted: bool,
) -> bool {
    if !include_deleted && row.get("deletedAt").is_some_and(|v| !v.is_null()) {
        return false;
    }
    if branches.is_empty() {
        return false;
    }
    branches
        .iter()
        .any(|b| eval_branch(state, table, row, b, props))
}

pub(super) fn eval_branch(
    state: &InMemoryState,
    table: &PgTableDescriptor,
    row: &PgRow,
    branch: &ScopedQueryBranch,
    props: &InteractionProps,
) -> bool {
    let retired = sanitize_retired_query(table, &branch.query);
    if retired.matches_nothing {
        return false;
    }
    for (k, v) in &retired.query {
        if !eval_field_cond(state, table, row, k, v, props) {
            return false;
        }
    }
    for pred in &branch.scope_predicates {
        if !eval_scope_pred(state, row, pred) {
            return false;
        }
    }
    true
}

/// Whether the record `row` names in `column` carries one of `label_ids`, in the join table of one
/// of `kinds`.
fn names_a_record_carrying(
    state: &InMemoryState,
    row: &PgRow,
    column: &str,
    kinds: &[LabelJoin],
    label_ids: &[Uuid],
) -> bool {
    let Some(named) = row.get(column).and_then(|id| extract_uuid(id).ok()) else {
        return false;
    };
    kinds
        .iter()
        .filter_map(|kind| state.m2m.get(&kind.join_table))
        .flatten()
        .any(|(record, label)| *record == named && label_ids.contains(label))
}

pub(super) fn eval_scope_pred(state: &InMemoryState, row: &PgRow, pred: &ScopePredicate) -> bool {
    let row_id = row.get("_id").and_then(|v| extract_uuid(v).ok());
    match pred {
        ScopePredicate::False => false,
        ScopePredicate::AllColumnsNull(cols) => cols
            .iter()
            .all(|col| row.get(col).is_none_or(Value::is_null)),
        ScopePredicate::ColumnIn { column, values } => row
            .get(column)
            .and_then(Value::as_str)
            .is_some_and(|value| values.iter().any(|one| one == value)),
        ScopePredicate::ColumnIs { column, id } => row
            .get(column)
            .and_then(|value| extract_uuid(value).ok())
            .is_some_and(|value| value == *id),
        ScopePredicate::AboveOtherColumnTimes {
            column,
            other,
            times,
        } => {
            let number = |column: &str| row.get(column).and_then(Value::as_f64);
            number(column)
                .zip(number(other))
                .is_some_and(|(value, other)| value > times * other)
        }
        ScopePredicate::KeyLinkedToNoLabel {
            column,
            kinds,
            label_ids,
        } => !names_a_record_carrying(state, row, column, kinds, label_ids),
        ScopePredicate::KeyLinkedToAnyLabel {
            column,
            kinds,
            label_ids,
        } => names_a_record_carrying(state, row, column, kinds, label_ids),
        ScopePredicate::NotHasAnyLabel {
            join_table,
            label_ids,
            ..
        } => {
            let Some(rid) = row_id else {
                return true;
            };
            let pairs = state.m2m.get(join_table);
            !pairs.is_some_and(|ps| ps.iter().any(|(s, d)| *s == rid && label_ids.contains(d)))
        }
        ScopePredicate::HasAnyLabel {
            join_table,
            label_ids,
            ..
        } => {
            let Some(rid) = row_id else {
                return false;
            };
            state
                .m2m
                .get(join_table)
                .is_some_and(|ps| ps.iter().any(|(s, d)| *s == rid && label_ids.contains(d)))
        }
        ScopePredicate::OwnedByGrant {
            owner_user_table,
            owner_team_table,
            fk_column,
            user_id,
            grant_team_ids,
        } => {
            let Some(rid) = row_id else {
                return false;
            };
            let rid_str = rid.to_string();
            let user_owns = user_id.is_some_and(|uid| {
                let uid_str = uid.to_string();
                state.tables.get(owner_user_table).is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r.get("deletedAt").is_none_or(Value::is_null)
                            && r.get(fk_column)
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                                == Some(rid_str.as_str())
                            && r.get("userId")
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                                == Some(uid_str.as_str())
                    })
                })
            });
            let team_owns = !grant_team_ids.is_empty()
                && state.tables.get(owner_team_table).is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r.get("deletedAt").is_none_or(Value::is_null)
                            && r.get(fk_column)
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                                == Some(rid_str.as_str())
                            && r.get("teamId")
                                .and_then(|v| extract_uuid(v).ok())
                                .is_some_and(|tid| grant_team_ids.contains(&tid))
                    })
                });
            user_owns || team_owns
        }
        ScopePredicate::InOwnedRecords {
            column,
            kinds,
            user_id,
            grant_team_ids,
            project_id,
            also_ids,
            or_null,
        } => {
            let Some(named) = row.get(column).filter(|v| !v.is_null()) else {
                return *or_null;
            };
            let Ok(named) = extract_uuid(named) else {
                return false;
            };
            let is_uuid_in = |r: &PgRow, col: &str, ids: &[Uuid]| {
                r.get(col)
                    .and_then(|v| extract_uuid(v).ok())
                    .is_some_and(|id| ids.contains(&id))
            };
            // An owner row of `table` naming the record, of the project when there is one, whose
            // `owner_column` is one of `owners`.
            let owned_in = |table: &str, fk_column: &str, owner_column: &str, owners: &[Uuid]| {
                state.tables.get(table).is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r.get("deletedAt").is_none_or(Value::is_null)
                            && is_uuid_in(r, fk_column, &[named])
                            && project_id.is_none_or(|pid| is_uuid_in(r, "projectId", &[pid]))
                            && is_uuid_in(r, owner_column, owners)
                    })
                })
            };
            let user_ids: Vec<Uuid> = user_id.iter().copied().collect();
            also_ids.contains(&named)
                || kinds.iter().any(|kind| {
                    owned_in(&kind.user_table, &kind.fk_column, "userId", &user_ids)
                        || owned_in(&kind.team_table, &kind.fk_column, "teamId", grant_team_ids)
                })
        }
        ScopePredicate::ParentListReadable {
            join_table,
            parent_table,
            parent_predicates,
            on_one,
            is_live,
            ..
        } => {
            let parent_ids: Vec<Uuid> = state
                .m2m
                .get(join_table)
                .into_iter()
                .flatten()
                .filter(|(child, _)| Some(*child) == row_id)
                .map(|(_, parent)| *parent)
                .collect();
            let meets = state.tables.get(parent_table).is_some_and(|rows| {
                rows.iter().any(|pr| {
                    (!is_live || pr.get("deletedAt").is_none_or(Value::is_null))
                        && pr
                            .get("_id")
                            .and_then(|v| extract_uuid(v).ok())
                            .is_some_and(|id| parent_ids.contains(&id))
                        && parent_predicates
                            .iter()
                            .all(|pp| eval_scope_pred(state, pr, pp))
                })
            });
            meets == *on_one
        }
        ScopePredicate::ParentReadable {
            child_fk_column,
            parent_table,
            parent_predicates,
        } => {
            let Some(parent_id) = row
                .get(child_fk_column)
                .and_then(|v| extract_uuid(v).ok())
                .map(|u| u.to_string())
            else {
                return false;
            };
            let Some(parent_rows) = state.tables.get(parent_table) else {
                return false;
            };
            parent_rows.iter().any(|pr| {
                pr.get("deletedAt").is_none_or(Value::is_null)
                    && pr
                        .get("_id")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                        == Some(parent_id.as_str())
                    && parent_predicates
                        .iter()
                        .all(|pp| eval_scope_pred(state, pr, pp))
            })
        }
        ScopePredicate::LinkedToNothing { join_table, .. } => {
            let links = state.m2m.get(join_table);
            !links.is_some_and(|links| links.iter().any(|(source, _)| Some(*source) == row_id))
        }
        ScopePredicate::NamedByNone { table, column } => {
            let id_in = |row: &PgRow, column: &str| {
                let id = row.get(column)?;
                extract_uuid(id).ok()
            };
            !state.tables.get(table).is_some_and(|records| {
                records.iter().any(|record| {
                    record.get("deletedAt").is_none_or(Value::is_null)
                        && id_in(record, column).is_some_and(|id| Some(id) == row_id)
                        && id_in(record, "projectId") == id_in(row, "projectId")
                })
            })
        }
        ScopePredicate::ProjectHasRecord {
            table,
            project_id,
            predicates,
        } => state.tables.get(table).is_some_and(|records| {
            records.iter().any(|record| {
                record.get("deletedAt").is_none_or(Value::is_null)
                    && record
                        .get("projectId")
                        .and_then(|id| extract_uuid(id).ok())
                        .is_some_and(|id| id == *project_id)
                    && predicates
                        .iter()
                        .all(|pred| eval_scope_pred(state, record, pred))
            })
        }),
        ScopePredicate::MadeByOrShared {
            person,
            said_in,
            shared,
        } => {
            let made_by = row
                .get("createdByUserId")
                .and_then(|id| extract_uuid(id).ok());
            let says = row.get(said_in).and_then(|said| said.get(shared));
            made_by == Some(*person) || says == Some(&Value::Bool(true))
        }
        ScopePredicate::PrivateRecord(condition) => eval_private_record(state, row, condition),
        // The rows in memory are not read as an AI run's rule reads them, in SQL: a rule on AI
        // runs keeps every row from the reader it narrows.
        ScopePredicate::AiRun(_) => false,
        // Nor as a subject's readers' rule reads them: it keeps every row from the run.
        ScopePredicate::ReadAudience(_) => false,
        // Nor is it known whose they are: a list of somebody's has none.
        ScopePredicate::Whose(_) => false,
        // Nor are a timeline's rows put in their order: a delete by query leaves every one.
        ScopePredicate::KeptOnDelete { stays, .. } => *stays,
        ScopePredicate::NotPendingInvitee(reader) => eval_not_pending_invitee(state, row, *reader),
        ScopePredicate::Or(items) => items.iter().any(|p| eval_scope_pred(state, row, p)),
        ScopePredicate::And(items) => items.iter().all(|p| eval_scope_pred(state, row, p)),
    }
}

/// `ScopePredicate::PrivateRecord` over the rows in memory, as PostgreSQL reads it: a deleted
/// record is none, but where a row names one (`RecordReach::Names`), which is left out deleted
/// or not.
fn eval_private_record(
    state: &InMemoryState,
    row: &PgRow,
    condition: &PrivateRecordCondition,
) -> bool {
    match condition {
        PrivateRecordCondition::Readable {
            kind,
            reach,
            user_id,
        } => {
            let owns =
                |record: Uuid| user_id.is_some_and(|user| owns_record(state, kind, record, user));
            match reach {
                RecordReach::Itself => !is_private(row) || id_in(row, "_id").is_some_and(owns),
                RecordReach::PartOf { column, optional } => {
                    id_in(row, column).map_or(*optional, |record| {
                        live_rows(state, kind.table).any(|found| {
                            names(found, "_id", record) && (!is_private(found) || owns(record))
                        })
                    })
                }
                RecordReach::Names { column } => id_in(row, column).is_none_or(|record| {
                    !state
                        .tables
                        .get(kind.table)
                        .into_iter()
                        .flatten()
                        .any(|found| {
                            names(found, "_id", record) && is_private(found) && !owns(record)
                        })
                }),
            }
        }
        PrivateRecordCondition::Reachable {
            kind,
            column,
            allows_no_record,
            reach,
        } => id_in(row, column).map_or(*allows_no_record, |record| {
            live_rows(state, kind.table).any(|found| {
                names(found, "_id", record)
                    && (!is_private(found) || reach_owns(state, kind, record, reach))
            })
        }),
        PrivateRecordCondition::Unreachable { kind, reach } => {
            id_in(row, "_id").is_some_and(|record| {
                live_rows(state, kind.table).any(|found| {
                    names(found, "_id", record)
                        && is_private(found)
                        && !reach_owns(state, kind, record, reach)
                })
            })
        }
    }
}

/// Evaluates `ScopePredicate::NotPendingInvitee` in memory over seeded `TeamMember` rows.
fn eval_not_pending_invitee(state: &InMemoryState, row: &PgRow, reader: ProfileReader) -> bool {
    let Some(person_id) = id_in(row, "_id") else {
        return true;
    };
    in_memory_withheld_profile(state, person_id, reader, None).is_none()
}

/// Resolves a single person's withheld profile in memory for `reader` (matching Postgres).
fn in_memory_withheld_profile(
    state: &InMemoryState,
    person_id: Uuid,
    reader: ProfileReader,
    preferred_project_id: Option<Uuid>,
) -> Option<WithheldProfile> {
    let reader_user_id = match reader {
        ProfileReader::User(uid) => Some(uid),
        ProfileReader::Project(_) => None,
    };
    if reader_user_id == Some(person_id) {
        return None;
    }
    let reader_projects: HashSet<Uuid> = match reader {
        ProfileReader::Project(pid) => [pid].into_iter().collect(),
        ProfileReader::User(uid) => live_rows(state, "TeamMember")
            .filter(|tm| id_in(tm, "userId") == Some(uid))
            .filter_map(|tm| id_in(tm, "projectId"))
            .collect(),
    };
    if reader_projects.is_empty() {
        return None;
    }
    let memberships: Vec<MembershipRecord> = live_rows(state, "TeamMember")
        .filter(|tm| {
            id_in(tm, "userId") == Some(person_id)
                && id_in(tm, "projectId").is_some_and(|pid| reader_projects.contains(&pid))
        })
        .filter_map(|tm| {
            Some(MembershipRecord {
                user_id: id_in(tm, "userId")?,
                project_id: id_in(tm, "projectId")?,
                has_accepted_invitation: tm
                    .get("hasAcceptedInvitation")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                invitee_name: tm
                    .get("inviteeName")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                invitee_email: tm
                    .get("inviteeEmail")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                created_at: tm
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
        })
        .collect();
    pending_invitee_profiles::resolve_withheld_profiles(
        &memberships,
        reader_user_id,
        preferred_project_id,
    )
    .remove(&person_id)
}

/// Whether `row` is a private record.
fn is_private(row: &PgRow) -> bool {
    row.get("isPrivate").and_then(Value::as_bool) == Some(true)
}

/// Whether `user` owns the private record `record`: named on it, or a member of a team named
/// on it who has accepted their invitation.
fn owns_record(state: &InMemoryState, kind: &PrivateRecordKind, record: Uuid, user: Uuid) -> bool {
    let by_name = live_rows(state, kind.owner_user_table)
        .any(|owner| names(owner, kind.key, record) && names(owner, "userId", user));
    by_name
        || owner_teams(state, kind, record).any(|team| {
            live_rows(state, "TeamMember").any(|member| {
                names(member, "teamId", team)
                    && names(member, "userId", user)
                    && member.get("hasAcceptedInvitation") == Some(&Value::Bool(true))
            })
        })
}

/// Whether a write with `reach` owns the private record `record`: the person's own, or a
/// team's of its own - a labelled team's carrying one of its labels.
fn reach_owns(
    state: &InMemoryState,
    kind: &PrivateRecordKind,
    record: Uuid,
    reach: &WriteReach,
) -> bool {
    let by_name = reach.user_id.is_some_and(|user| {
        live_rows(state, kind.owner_user_table)
            .any(|owner| names(owner, kind.key, record) && names(owner, "userId", user))
    });
    let labelled = |team: Uuid, labels: &[Uuid]| {
        owner_teams(state, kind, record).any(|owner| owner == team)
            && state.m2m.get(kind.label_table).is_some_and(|pairs| {
                pairs
                    .iter()
                    .any(|(on, label)| *on == record && labels.contains(label))
            })
    };
    by_name
        || owner_teams(state, kind, record).any(|team| reach.team_ids.contains(&team))
        || reach
            .labelled_teams
            .iter()
            .any(|(team, labels)| labelled(*team, labels))
}

/// The teams named, by rows not deleted, as owning the private record `record`.
fn owner_teams<'a>(
    state: &'a InMemoryState,
    kind: &'a PrivateRecordKind,
    record: Uuid,
) -> impl Iterator<Item = Uuid> + 'a {
    live_rows(state, kind.owner_team_table)
        .filter(move |owner| names(owner, kind.key, record))
        .filter_map(|owner| id_in(owner, "teamId"))
}

/// The rows of `table` in memory that are not deleted.
fn live_rows<'a>(state: &'a InMemoryState, table: &str) -> impl Iterator<Item = &'a PgRow> {
    state
        .tables
        .get(table)
        .into_iter()
        .flatten()
        .filter(|row| row.get("deletedAt").is_none_or(Value::is_null))
}

/// Whether `row`'s `column` names the record `id`.
fn names(row: &PgRow, column: &str, id: Uuid) -> bool {
    row.get(column).and_then(|value| extract_uuid(value).ok()) == Some(id)
}

pub(super) fn eval_field_cond(
    state: &InMemoryState,
    table: &PgTableDescriptor,
    row: &PgRow,
    key: &str,
    cond: &Value,
    props: &InteractionProps,
) -> bool {
    if let Some(tag) = cond
        .as_object()
        .and_then(|m| m.get("_type"))
        .and_then(Value::as_str)
    {
        match ObjectType::parse(tag) {
            Some(ObjectType::MultiSearch) => {
                let term = cond.as_object().map(searched_text);
                let Some(Ok(term)) = term else {
                    return false;
                };
                let term = term.to_ascii_lowercase();
                return cond
                    .get("fields")
                    .and_then(Value::as_array)
                    .is_some_and(|fields| {
                        fields.iter().any(|f| {
                            f.as_str()
                                .and_then(|col| row.get(col))
                                .and_then(val_as_cmp_str)
                                .is_some_and(|s| s.to_ascii_lowercase().contains(&term))
                        })
                    });
            }
            Some(ObjectType::OwnedBy) => {
                let Some(entry) = OwnerTableRegistry::get(table.table_name) else {
                    return false;
                };
                let mode = cond.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
                let mut uids: Vec<Uuid> = cond
                    .get("userIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                    .unwrap_or_default();
                let mut tids: Vec<Uuid> = cond
                    .get("teamIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                    .unwrap_or_default();
                if cond.get("me").and_then(Value::as_bool) == Some(true) {
                    if let Some(u) = props
                        .user_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok())
                    {
                        uids.push(u);
                    }
                }
                if cond.get("myTeams").and_then(Value::as_bool) == Some(true) {
                    for t in &props.user_team_ids {
                        if let Ok(u) = Uuid::parse_str(t) {
                            tids.push(u);
                        }
                    }
                }
                let rid = row.get("_id").and_then(|v| extract_uuid(v).ok());
                let Some(rid) = rid else {
                    return false;
                };
                let rid_s = rid.to_string();
                let row_uids: Vec<Uuid> = state
                    .tables
                    .get(entry.owner_user_table)
                    .map(|rs| {
                        rs.iter()
                            .filter(|r| {
                                r.get("deletedAt").is_none_or(Value::is_null)
                                    && r.get(entry.fk_column)
                                        .and_then(Value::as_str)
                                        .map(str::to_ascii_lowercase)
                                        .as_deref()
                                        == Some(rid_s.as_str())
                            })
                            .filter_map(|r| r.get("userId").and_then(|v| extract_uuid(v).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                let row_tids: Vec<Uuid> = state
                    .tables
                    .get(entry.owner_team_table)
                    .map(|rs| {
                        rs.iter()
                            .filter(|r| {
                                r.get("deletedAt").is_none_or(Value::is_null)
                                    && r.get(entry.fk_column)
                                        .and_then(Value::as_str)
                                        .map(str::to_ascii_lowercase)
                                        .as_deref()
                                        == Some(rid_s.as_str())
                            })
                            .filter_map(|r| r.get("teamId").and_then(|v| extract_uuid(v).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                return match mode {
                    "AnyOwner" => !row_uids.is_empty() || !row_tids.is_empty(),
                    "NoOwner" => row_uids.is_empty() && row_tids.is_empty(),
                    "AnyOf" => {
                        row_uids.iter().any(|u| uids.contains(u))
                            || row_tids.iter().any(|t| tids.contains(t))
                    }
                    "NoneOf" => {
                        !row_uids.iter().any(|u| uids.contains(u))
                            && !row_tids.iter().any(|t| tids.contains(t))
                    }
                    _ => false,
                };
            }
            Some(ObjectType::FilterGroups) => {
                let mode = cond.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
                let groups = cond.get("groups").and_then(Value::as_array);
                let any_matched = groups.is_some_and(|gs| {
                    gs.iter().any(|g| {
                        g.as_object().is_some_and(|m| {
                            m.iter()
                                .all(|(gk, gv)| eval_field_cond(state, table, row, gk, gv, props))
                        })
                    })
                });
                return if mode == "NoneOf" {
                    !any_matched
                } else {
                    any_matched
                };
            }
            Some(ObjectType::LinkedTo) => {
                let mode = cond.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
                let Some(rels) = cond.get("relations").and_then(Value::as_object) else {
                    return false;
                };
                let rid = row.get("_id").and_then(|v| extract_uuid(v).ok());
                let mut matched = false;
                for (rname, ids_v) in rels {
                    let ids: Vec<Uuid> = ids_v
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                        .unwrap_or_default();
                    if let Some(link) = find_link_table_relation(table.table_name, rname) {
                        if let Some(rid_u) = rid {
                            let rid_s = rid_u.to_string();
                            if state.tables.get(link.link_table).is_some_and(|rs| {
                                rs.iter().any(|r| {
                                    r.get(link.record_column)
                                        .and_then(Value::as_str)
                                        .map(str::to_ascii_lowercase)
                                        .as_deref()
                                        == Some(rid_s.as_str())
                                        && r.get(link.linked_column)
                                            .and_then(|v| extract_uuid(v).ok())
                                            .is_some_and(|u| ids.contains(&u))
                                })
                            }) {
                                matched = true;
                            }
                        }
                    } else if let Some(rel) = find_relation(table, rname)
                        .filter(|rel| rel.relation_type == "many-to-many")
                    {
                        if let (Some(jt), Some(rid_u)) = (rel.join_table, rid) {
                            if state.m2m.get(jt).is_some_and(|ps| {
                                ps.iter().any(|(s, d)| *s == rid_u && ids.contains(d))
                            }) {
                                matched = true;
                            }
                        }
                    } else if row
                        .get(rname)
                        .and_then(|v| extract_uuid(v).ok())
                        .is_some_and(|u| ids.contains(&u))
                    {
                        matched = true;
                    }
                }
                return if mode == "NoneOf" { !matched } else { matched };
            }
            _ => {}
        }
    }

    // A key naming a relation: a many-to-many one reads its join table, a many-to-one one
    // its foreign key, and one with neither (none is) reads as the plain key it is.
    let relation = find_relation(table, key)
        .map(|rel| (rel.relation_type == "many-to-many", rel.join_column, rel));
    match relation {
        Some((true, _, rel)) => {
            let row_id = row.get("_id").and_then(|v| extract_uuid(v).ok());
            let (Some(jt), Some(rid)) = (rel.join_table, row_id) else {
                return false;
            };
            let linked: Vec<Uuid> = state
                .m2m
                .get(jt)
                .map(|ps| {
                    ps.iter()
                        .filter(|(s, _)| *s == rid)
                        .map(|(_, d)| *d)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(tag) = cond
                .as_object()
                .and_then(|m| m.get("_type"))
                .and_then(Value::as_str)
            {
                let ids: Vec<Uuid> = cond
                    .get("value")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                    .unwrap_or_default();
                return match tag {
                    "Includes" => ids.iter().any(|id| linked.contains(id)),
                    "IncludesNone" | "IncludesNoneOrNull" => {
                        !ids.iter().any(|id| linked.contains(id))
                    }
                    "IncludesAll" => ids.iter().all(|id| linked.contains(id)),
                    "IsNull" => linked.is_empty(),
                    "NotNull" => !linked.is_empty(),
                    _ => false,
                };
            }
            if let Ok(u) = extract_uuid(cond) {
                return linked.contains(&u);
            }
            if let (Some(target), Some(nested)) = (target_table_of(rel), cond.as_object()) {
                let mut seen = relation_conditions(table, key, props, true);
                seen.extend(filter_conditions(target, nested, props, None));
                let mut deeper = props.clone();
                deeper.ignore_hooks = false;
                return state.tables.get(target.table_name).is_some_and(|trows| {
                    linked.iter().any(|linked_id| {
                        let lid_s = linked_id.to_string();
                        trows.iter().any(|tr| {
                            tr.get("_id")
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                                == Some(lid_s.as_str())
                                && nested.iter().all(|(nk, nv)| {
                                    eval_field_cond(state, target, tr, nk, nv, &deeper)
                                })
                                && seen
                                    .iter()
                                    .all(|condition| eval_scope_pred(state, tr, condition))
                        })
                    })
                });
            }
            return true;
        }
        Some((false, Some(fk), rel)) => {
            if cond.is_string()
                || cond.is_null()
                || cond.is_array()
                || cond.as_object().and_then(|m| m.get("_type")).is_some()
            {
                return eval_scalar_cond(row.get(fk), cond);
            }
            if let (Some(target), Some(nested)) = (target_table_of(rel), cond.as_object()) {
                return eval_m2o_nested_relation(state, table, row, key, fk, target, nested, props);
            }
        }
        _ => {}
    }

    eval_scalar_cond(row.get(key), cond)
}

#[allow(clippy::too_many_arguments)]
fn eval_m2o_nested_relation(
    state: &InMemoryState,
    table: &PgTableDescriptor,
    row: &PgRow,
    key: &str,
    fk: &str,
    target: &PgTableDescriptor,
    nested: &Map<String, Value>,
    props: &InteractionProps,
) -> bool {
    let Some(fk_id) = row.get(fk).and_then(|v| extract_uuid(v).ok()) else {
        return false;
    };
    let fk_s = fk_id.to_string();
    // The related records a filter through a relation to private records matches
    // are those the caller sees (`record_privacy::relation_conditions`); a level
    // deeper is no filter of the request's own, whatever its hooks.
    let mut seen = relation_conditions(table, key, props, true);
    // And where they read what it compares (`related_columns::filter_conditions`).
    seen.extend(filter_conditions(target, nested, props, None));
    let pending_reader = if target.table_name == pending_invitee_profiles::USER_TABLE_NAME
        && !pending_invitee_profiles::sees_every_profile(props)
    {
        pending_invitee_profiles::profile_reader(props, None, None)
    } else {
        None
    };
    if let Some(reader) = pending_reader {
        if pending_invitee_profiles::filter_targets_profile_columns(nested) {
            seen.push(ScopePredicate::NotPendingInvitee(reader));
        }
    }
    let preferred_project_id = pending_invitee_profiles::reader_project_id(props, None, None);
    let mut deeper = props.clone();
    deeper.ignore_hooks = false;
    state.tables.get(target.table_name).is_some_and(|trows| {
        trows.iter().any(|tr| {
            tr.get("_id")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .as_deref()
                == Some(fk_s.as_str())
                && nested.iter().all(|(nk, nv)| {
                    if nk == pending_invitee_profiles::ADDRESS_COLUMN && !nv.is_null() {
                        if let Some(reader) = pending_reader {
                            let shown = in_memory_withheld_profile(
                                state,
                                fk_id,
                                reader,
                                preferred_project_id,
                            )
                            .and_then(|p| p.invitee_email)
                            .map(Value::String);
                            let cell = shown.as_ref().or_else(|| tr.get(nk));
                            return eval_scalar_cond(cell, nv);
                        }
                    }
                    eval_field_cond(state, target, tr, nk, nv, &deeper)
                })
                && seen
                    .iter()
                    .all(|condition| eval_scope_pred(state, tr, condition))
        })
    })
}

pub(super) fn eval_scalar_cond(cell: Option<&Value>, cond: &Value) -> bool {
    let is_null = cell.is_none_or(Value::is_null);
    if cond.is_null() {
        return is_null;
    }
    if let Some(map) = cond.as_object() {
        if let Some(tag) = map.get("_type").and_then(Value::as_str) {
            if let Some(op) = ObjectType::parse(tag) {
                let rhs = map.get("value").unwrap_or(&Value::Null);
                match op {
                    ObjectType::IsNull => return is_null,
                    ObjectType::NotNull => return !is_null,
                    ObjectType::EqualTo => return scalar_eq(cell, rhs),
                    ObjectType::EqualToOrNull => return is_null || scalar_eq(cell, rhs),
                    ObjectType::NotEqual => return !is_null && !scalar_eq(cell, rhs),
                    ObjectType::NotEqualOrNull => return is_null || !scalar_eq(cell, rhs),
                    ObjectType::GreaterThan => {
                        return scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Greater)
                    }
                    ObjectType::GreaterThanOrEqual => {
                        return matches!(
                            scalar_cmp(cell, rhs),
                            Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                        )
                    }
                    ObjectType::GreaterThanOrNull => {
                        return is_null
                            || scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Greater)
                    }
                    ObjectType::LessThan => {
                        return scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Less)
                    }
                    ObjectType::LessThanOrEqual => {
                        return matches!(
                            scalar_cmp(cell, rhs),
                            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                        )
                    }
                    ObjectType::LessThanOrNull => {
                        return is_null || scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Less)
                    }
                    ObjectType::InBetween => {
                        let start = map.get("startValue").unwrap_or(&Value::Null);
                        let end = map.get("endValue").unwrap_or(&Value::Null);
                        let inc = map
                            .get("includesEnd")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let ge = matches!(
                            scalar_cmp(cell, start),
                            Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                        );
                        let le = if inc {
                            matches!(
                                scalar_cmp(cell, end),
                                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                            )
                        } else {
                            scalar_cmp(cell, end) == Some(std::cmp::Ordering::Less)
                        };
                        return ge && le;
                    }
                    ObjectType::Search
                    | ObjectType::StartsWith
                    | ObjectType::EndsWith
                    | ObjectType::NotContains => {
                        let Ok(asked) = searched_text(map) else {
                            return false;
                        };
                        let asked = asked.to_ascii_lowercase();
                        let is_found = cell.and_then(val_as_cmp_str).is_some_and(|text| {
                            let text = text.to_ascii_lowercase();
                            match op {
                                ObjectType::StartsWith => text.starts_with(&asked),
                                ObjectType::EndsWith => text.ends_with(&asked),
                                _ => text.contains(&asked),
                            }
                        });
                        return if op == ObjectType::NotContains {
                            is_null || !is_found
                        } else {
                            is_found
                        };
                    }
                    ObjectType::Includes => {
                        return rhs
                            .as_array()
                            .is_some_and(|arr| arr.iter().any(|v| scalar_eq(cell, v)));
                    }
                    ObjectType::IncludesAll => {
                        return rhs.as_array().is_some_and(|arr| {
                            arr.is_empty() || (!is_null && arr.iter().all(|v| scalar_eq(cell, v)))
                        });
                    }
                    ObjectType::IncludesNone => {
                        return !is_null
                            && rhs
                                .as_array()
                                .is_some_and(|arr| !arr.iter().any(|v| scalar_eq(cell, v)));
                    }
                    ObjectType::IncludesNoneOrNull => {
                        return is_null
                            || rhs
                                .as_array()
                                .is_some_and(|arr| !arr.iter().any(|v| scalar_eq(cell, v)));
                    }
                    ObjectType::Wildcard | ObjectType::NotWildcard => {
                        let patterns = extract_wildcard_patterns(map).unwrap_or_default();
                        let matched = cell.and_then(val_as_cmp_str).is_some_and(|hay| {
                            patterns
                                .iter()
                                .any(|g| like_matches_ci(&hay, &glob_to_like_pattern(g)))
                        });
                        return if op == ObjectType::NotWildcard {
                            is_null || !matched
                        } else {
                            matched
                        };
                    }
                    _ => {}
                }
            }
        }
    }
    let is_any_of = |values: &Vec<Value>| values.iter().any(|value| scalar_eq(cell, value));
    cond.as_array().is_some_and(is_any_of) || scalar_eq(cell, cond)
}

pub(super) fn scalar_eq(cell: Option<&Value>, cond: &Value) -> bool {
    let Some(lhs) = cell else {
        return cond.is_null();
    };
    let unwrapped = unwrap_typed_wire_scalar(cond).ok();
    let rhs = unwrapped.as_ref().unwrap_or(cond);
    if lhs == rhs {
        return true;
    }
    match (lhs, rhs) {
        (Value::String(a), Value::String(b)) => a.eq_ignore_ascii_case(b),
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => false,
    }
}

pub(super) fn scalar_cmp(cell: Option<&Value>, cond: &Value) -> Option<std::cmp::Ordering> {
    let lhs = cell?;
    let rhs = unwrap_typed_wire_scalar(cond).ok()?;
    match (lhs, &rhs) {
        (Value::Number(a), Value::Number(b)) => a.as_f64()?.partial_cmp(&b.as_f64()?),
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

pub(super) fn val_as_cmp_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(super) fn like_matches_ci(haystack: &str, pattern: &str) -> bool {
    let h: Vec<char> = haystack.to_ascii_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let mut hi = 0usize;
    let mut pi = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_hi = 0usize;

    while hi < h.len() {
        if pi < p.len() && p[pi] == '\\' && pi + 1 < p.len() {
            if h[hi] == p[pi + 1] {
                hi += 1;
                pi += 2;
                continue;
            }
        } else if pi < p.len() && (p[pi] == '_' || p[pi] == h[hi]) {
            hi += 1;
            pi += 1;
            continue;
        } else if pi < p.len() && p[pi] == '%' {
            star_pi = Some(pi);
            star_hi = hi;
            pi += 1;
            continue;
        }
        if let Some(sp) = star_pi {
            pi = sp + 1;
            star_hi += 1;
            hi = star_hi;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

/// The value a sort item orders `row` by: its column, or a related record's, read through the
/// related rows the row holds.
fn sort_value<'a>(row: &'a PgRow, item: &SortItem) -> Option<&'a Value> {
    let mut path = item
        .relations
        .iter()
        .map(String::as_str)
        .chain([item.column.as_str()]);
    let mut value = row.get(path.next()?)?;
    for key in path {
        value = value.get(key)?;
    }
    Some(value)
}

pub(super) fn compare_rows(a: &PgRow, b: &PgRow, sort_items: &[SortItem]) -> std::cmp::Ordering {
    for item in sort_items {
        let va = sort_value(a, item).filter(|value| !value.is_null());
        let vb = sort_value(b, item).filter(|value| !value.is_null());
        // Where a record holding no value goes: where the sort says, else where Postgres puts
        // it - last ascending, first descending.
        let nulls_first = match item.nulls {
            Some(crate::query::SortNulls::First) => true,
            Some(crate::query::SortNulls::Last) => false,
            None => item.direction == SortDirection::Desc,
        };
        let ord = match (va, vb) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) if nulls_first => return std::cmp::Ordering::Less,
            (None, Some(_)) => return std::cmp::Ordering::Greater,
            (Some(_), None) if nulls_first => return std::cmp::Ordering::Greater,
            (Some(_), None) => return std::cmp::Ordering::Less,
            (Some(Value::Number(na)), Some(Value::Number(nb))) => na
                .as_f64()
                .unwrap_or(0.0)
                .partial_cmp(&nb.as_f64().unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal),
            (Some(Value::Bool(ba)), Some(Value::Bool(bb))) => ba.cmp(bb),
            (Some(x), Some(y)) => val_as_cmp_str(x).cmp(&val_as_cmp_str(y)),
        };
        if ord != std::cmp::Ordering::Equal {
            return match item.direction {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            };
        }
    }
    std::cmp::Ordering::Equal
}

/// A list a move holds in memory: its rows as read, the numbers written back to the executor.
struct InMemoryLockedList<'a> {
    executor: &'a InMemoryPgExecutor,
    req: LockListExecRequest,
    places: Vec<ListPlace>,
}

#[async_trait]
impl LockedList for InMemoryLockedList<'_> {
    fn places(&self) -> &[ListPlace] {
        &self.places
    }

    async fn write(
        self: Box<Self>,
        changed: &[MovedRow],
        _writes: &[(Uuid, Arc<dyn WritesWithRecord>)],
    ) -> Result<(), DbError> {
        if changed.is_empty() {
            return Ok(());
        }
        let compiled = compile_list_write(&self.req, changed)?;
        let mut state = self.executor.state.lock();
        state.executed_sql.push(compiled);
        InMemoryPgExecutor::take_injected_write_error(&mut state, self.req.table.table_name)?;
        if let Some(rows) = state.tables.get_mut(self.req.table.table_name) {
            for moved in changed {
                let row = rows.iter_mut().find(|row| {
                    row.get("_id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.eq_ignore_ascii_case(&moved.id))
                });
                if let Some(row) = row {
                    row.insert(self.req.column.clone(), json!(moved.order));
                }
            }
        }
        Ok(())
    }
}

#[async_trait]
impl PgExecutor for InMemoryPgExecutor {
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let mut matched: Vec<PgRow> = state
            .tables
            .get(req.table.table_name)
            .map(|rows| {
                rows.iter()
                    .filter(|r| {
                        eval_branches(
                            &state,
                            req.table,
                            r,
                            &req.branches,
                            &req.props,
                            req.include_deleted,
                        )
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        matched.sort_by(|a, b| compare_rows(a, b, &req.sort_items));

        let skip = usize::try_from(req.skip).unwrap_or(usize::MAX);
        let limit = req.limit as usize;
        let page = matched.into_iter().skip(skip).take(limit);

        let mut projected = Vec::new();
        for row in page {
            let mut out = Map::new();
            for col in &req.select_plan.scalar_columns {
                if let Some(v) = row.get(col) {
                    out.insert(col.clone(), v.clone());
                } else {
                    out.insert(col.clone(), Value::Null);
                }
            }
            req.memory.take(bytes_of(&out))?;
            projected.push(out);
        }
        Ok(projected)
    }

    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let cap = req.up_to.map(|u| u.saturating_add(1));
        let mut total = 0u64;
        if let Some(rows) = state.tables.get(req.table.table_name) {
            for r in rows {
                if eval_branches(
                    &state,
                    req.table,
                    r,
                    &req.branches,
                    &req.props,
                    req.include_deleted,
                ) {
                    total += 1;
                    if cap.is_some_and(|c| total >= c) {
                        break;
                    }
                }
            }
        }
        Ok(total)
    }

    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let mut buckets: BTreeMap<Vec<String>, (BTreeMap<String, Value>, u64)> = BTreeMap::new();
        if let Some(rows) = state.tables.get(req.table.table_name) {
            for r in rows {
                if !eval_branches(
                    &state,
                    req.table,
                    r,
                    &req.branches,
                    &req.props,
                    req.include_deleted,
                ) {
                    continue;
                }
                let mut key_parts = Vec::with_capacity(req.group_by.len());
                let mut vals = BTreeMap::new();
                for col in &req.group_by {
                    let v = r.get(col).cloned().unwrap_or(Value::Null);
                    key_parts.push(v.to_string());
                    vals.insert(col.clone(), v);
                }
                buckets
                    .entry(key_parts)
                    .and_modify(|e| e.1 += 1)
                    .or_insert((vals, 1));
            }
        }

        let mut all: Vec<CountByGroupRow> = buckets
            .into_values()
            .map(|(values, count)| CountByGroupRow { values, count })
            .collect();
        all.sort_by_key(|a| std::cmp::Reverse(a.count));
        let has_more = all.len() > COUNT_BY_GROUP_MAX_GROUPS;
        all.truncate(COUNT_BY_GROUP_MAX_GROUPS);
        Ok(CountByGroupResult {
            groups: all,
            has_more,
        })
    }

    async fn insert(&self, req: &InsertExecRequest) -> Result<InsertExecResult, DbError> {
        let mut state = self.state.lock();
        let is_alone = req.rows.is_empty() && req.updates.is_empty();
        let before = (!is_alone).then(|| (state.tables.clone(), state.m2m.clone()));
        let written = Self::insert_row(&mut state, req).and_then(|()| {
            for RowInsert {
                table,
                compiled,
                row,
            } in &req.rows
            {
                state.executed_sql.push(compiled.clone());
                Self::take_injected_write_error(&mut state, table.table_name)?;
                Self::check_unique(&state, table.table_name, row, None)?;
                let rows = state.tables.entry(table.table_name.to_string());
                rows.or_default().push(row.clone());
            }
            let updates = req.updates.iter();
            updates
                .map(|update| Self::update_rows(&mut state, update))
                .collect::<Result<Vec<u64>, DbError>>()
        });
        if let (Err(_), Some(before)) = (&written, before) {
            (state.tables, state.m2m) = before;
        }
        Ok(InsertExecResult {
            row: req.row.clone(),
            updated: written?,
        })
    }

    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError> {
        Self::update_rows(&mut self.state.lock(), req)
    }

    async fn delete(&self, req: &DeleteExecRequest) -> Result<DeleteExecResult, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_write_error(&mut state, req.table.table_name)?;

        let matching_indices: Vec<usize> = state
            .tables
            .get(req.table.table_name)
            .map(|rows| {
                rows.iter()
                    .enumerate()
                    .filter(|(_, r)| {
                        eval_branches(
                            &state,
                            req.table,
                            r,
                            &req.branches,
                            &req.props,
                            req.hard_delete,
                        )
                    })
                    .map(|(idx, _)| idx)
                    .collect()
            })
            .unwrap_or_default();

        let deleted = matching_indices.len() as u64;
        let mut deleted_ids = Vec::with_capacity(matching_indices.len());
        let is_alone = req.updates.is_empty() || deleted == 0;
        let before = (!is_alone).then(|| (state.tables.clone(), state.m2m.clone()));
        if let Some(rows) = state.tables.get_mut(req.table.table_name) {
            for &idx in &matching_indices {
                if let Some(id) = rows
                    .get(idx)
                    .and_then(|row| row.get("_id"))
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
                {
                    deleted_ids.push(id);
                }
            }
            let to_remove: HashSet<usize> = matching_indices.into_iter().collect();
            let mut idx = 0usize;
            rows.retain(|_| {
                let keep = !to_remove.contains(&idx);
                idx += 1;
                keep
            });
        }
        let updates = req.updates.iter().filter(|_| !is_alone);
        let updated = updates
            .map(|update| Self::update_rows(&mut state, update))
            .collect::<Result<Vec<u64>, DbError>>();
        if let (Err(_), Some(before)) = (&updated, before) {
            (state.tables, state.m2m) = before;
        }
        Ok(DeleteExecResult {
            deleted,
            deleted_ids,
            updated: updated?,
        })
    }

    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError> {
        let compiled = compile_list_lock(req)?;
        let mut state = self.state.lock();
        state.executed_sql.push(compiled);
        let holds = |row: &PgRow, column: &str, value: &Value| match (row.get(column), value) {
            (None | Some(Value::Null), Value::Null) => true,
            (Some(Value::String(held)), Value::String(wanted)) => held.eq_ignore_ascii_case(wanted),
            (Some(held), wanted) => held == wanted,
            (None, _) => false,
        };
        let places = state
            .tables
            .get(req.table.table_name)
            .into_iter()
            .flatten()
            .filter(|row| row.get("deletedAt").is_none_or(Value::is_null))
            .filter(|row| {
                req.list
                    .iter()
                    .all(|(column, value)| holds(row, column, value))
            })
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_string();
                let order = row.get(&req.column).and_then(Value::as_i64);
                let created = row
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                Some((id, order, created))
            })
            .collect();
        Ok(Box::new(InMemoryLockedList {
            executor: self,
            req: req.clone(),
            places,
        }))
    }

    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        let mut state = self.state.lock();
        if let Ok(compiled) = compile_m2m_batch_read(join_table, src_col, dst_col, src_ids) {
            state.executed_sql.push(compiled);
        }
        let pairs = state
            .m2m
            .get(join_table)
            .map(|ps| {
                ps.iter()
                    .copied()
                    .filter(|(s, _)| src_ids.contains(s))
                    .collect()
            })
            .unwrap_or_default();
        Ok(pairs)
    }

    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError> {
        let state = self.state.lock();
        let mut out: HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)> = HashMap::new();
        for &rid in record_ids {
            let rid_s = rid.to_string();
            let uids: Vec<Uuid> = state
                .tables
                .get(owner_user_table)
                .map(|rs| {
                    rs.iter()
                        .filter(|r| {
                            r.get("deletedAt").is_none_or(Value::is_null)
                                && r.get(fk_col)
                                    .and_then(Value::as_str)
                                    .map(str::to_ascii_lowercase)
                                    .as_deref()
                                    == Some(rid_s.as_str())
                        })
                        .filter_map(|r| r.get("userId").and_then(|v| extract_uuid(v).ok()))
                        .collect()
                })
                .unwrap_or_default();
            let tids: Vec<Uuid> = state
                .tables
                .get(owner_team_table)
                .map(|rs| {
                    rs.iter()
                        .filter(|r| {
                            r.get("deletedAt").is_none_or(Value::is_null)
                                && r.get(fk_col)
                                    .and_then(Value::as_str)
                                    .map(str::to_ascii_lowercase)
                                    .as_deref()
                                    == Some(rid_s.as_str())
                        })
                        .filter_map(|r| r.get("teamId").and_then(|v| extract_uuid(v).ok()))
                        .collect()
                })
                .unwrap_or_default();
            out.insert(rid, (uids, tids));
        }
        Ok(out)
    }

    async fn snapshot_row_for_diff(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        columns: &[String],
    ) -> Result<Option<PgRow>, DbError> {
        let state = self.state.lock();
        let id_lower = id.to_string().to_ascii_lowercase();
        let found = state.tables.get(table.table_name).and_then(|rows| {
            rows.iter().find(|row| {
                row.get("deletedAt").is_none_or(Value::is_null)
                    && row
                        .get("_id")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                        == Some(id_lower.as_str())
            })
        });
        let Some(found) = found else {
            return Ok(None);
        };
        let mut out = Map::new();
        if let Some(v) = found.get("_id") {
            out.insert("_id".to_string(), v.clone());
        }
        for col in columns {
            if let Some(v) = found.get(col) {
                out.insert(col.clone(), v.clone());
            }
        }
        Ok(Some(out))
    }

    fn enforces_required_fields(&self) -> bool {
        self.state.lock().enforce_required_fields
    }
}
