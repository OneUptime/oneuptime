//! Lists that an update changes by their entries, `addToList` and `removeFromList` (Node's
//! `DatabaseService.getListWriteOfUpdate` and `ListEntries`).
//!
//! Every check and hook of such an update is handed each of these lists whole, in the update's
//! data, as if it had been sent so: the entries its row holds now, without the ones taken off,
//! with the ones added. Only the row's write is by entry: one that somebody else adds at the same
//! moment stays, and one they take off is not put back.

use super::*;
use crate::hooks::UpdateBy;
use std::collections::{BTreeMap, BTreeSet};

/// What a row's write does to one of its lists (Node's `ListEntryWrite`).
struct EntryWrite {
    /// The entries it adds, which the row did not hold, and takes off, which it held.
    change: ListChange,
    /// The list this leaves, as the update's data holds it.
    list: BTreeSet<Uuid>,
}

/// What a row's write does to the lists its update changes by their entries.
#[derive(Default)]
pub(super) struct EntryWrites(BTreeMap<String, EntryWrite>);

impl EntryWrites {
    /// `update_by` as its row is written, with only the entries of these lists. A list that a
    /// hook took out of the data, or wrote another one over, is written as the hook left it
    /// (Node's `getListEntryWritesToMake`).
    pub(super) fn by_entry<'a>(&self, update_by: &'a UpdateBy) -> Cow<'a, UpdateBy> {
        let mut written = Cow::Borrowed(update_by);
        for (list, write) in &self.0 {
            let left = update_by.data.get(list).and_then(entry_ids);
            if left.is_some_and(|left| write.list == left.into_iter().collect()) {
                let written = written.to_mut();
                written.data.remove(list);
                let changes = written.list_changes.get_or_insert_with(ListChanges::new);
                changes.insert(list.clone(), write.change.clone());
            }
        }
        written
    }
}

/// The ids of the records a list names; none for a value that is no list of records.
fn entry_ids(list: &Value) -> Option<Vec<Uuid>> {
    let entries = list.as_array()?;
    entries.iter().map(extract_list_entry_id).collect()
}

impl PgService {
    /// Node's `getListWriteOfUpdate`: puts the lists of `changes` into the data of `update_by`
    /// whole, and holds it to the one row it writes. Answers what that row's write does to them.
    /// An update that reaches no row is left without them, and writes none.
    pub(super) async fn send_lists_whole(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
        changes: ListChanges,
    ) -> Result<EntryWrites, DbError> {
        let lists = changes.keys().map(String::as_str);
        let rbac = &self.config.rbac;
        rbac.check_list_changes(table, lists, &update_by.props)?;
        let mut lists = changes.keys();
        if let Some(list) = lists.find(|list| update_by.data.contains_key(*list)) {
            return Err(DbError::BadData(sent_whole_and_by_entry_message(list)));
        }
        let select = changes
            .keys()
            .map(|list| (list.clone(), json!({ "_id": true })))
            .collect();
        let held = self
            .find_one_row_and_hold_update_to_it(table, update_by, &select)
            .await?;
        if held.writes_more {
            return Err(DbError::BadData(
                "Entries are added to the lists of one record at a time, and taken off them. Name the record by its ID."
                    .to_string(),
            ));
        }
        let mut writes = EntryWrites::default();
        let Some(row) = held.row else {
            return Ok(writes);
        };
        for (list, change) in changes {
            let held = row.get(&list).and_then(entry_ids);
            let mut entries = held.ok_or_else(|| {
                let record = table.singular_name;
                DbError::Database(format!("The {list} of the {record} could not be read."))
            })?;
            let ListChange {
                mut add,
                mut remove,
            } = change;
            add.retain(|id| !entries.contains(id));
            remove.retain(|id| entries.contains(id));
            entries.retain(|id| !remove.contains(id));
            entries.extend(&add);
            let whole = entries.iter().map(|id| json!({ "_id": id })).collect();
            update_by.data.insert(list.clone(), whole);
            let write = EntryWrite {
                change: ListChange { add, remove },
                list: entries.into_iter().collect(),
            };
            writes.0.insert(list, write);
        }
        Ok(writes)
    }
}
