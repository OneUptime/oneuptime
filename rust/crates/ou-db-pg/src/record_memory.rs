//! What the records of one read take in memory, and how much they may; and the same of what is
//! asked of many projects at once, each of which gets a copy of the filter.
//!
//! What they take is counted while they arrive, a related record once for each record it is
//! copied into. A read that takes more than its room ends there, and says how to ask for less. So
//! does one of a request, when the requests that are answered at the same time hold all the memory
//! that they share ([`answer_memory`]).

use crate::props::{DbError, InteractionProps};
use ou_runtime::answer_memory;
use serde_json::{Map, Value};
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const MIB: usize = 1024 * 1024;

/// How many entries a node of a `Map` has room for: it takes that room for its first one.
const NODE_ENTRIES: usize = 11;
/// What such a node takes.
const NODE_BYTES: usize = NODE_ENTRIES * (size_of::<String>() + size_of::<Value>());
/// How many entries a node of a large `Map` holds at least.
const FULL_NODE_ENTRIES: usize = NODE_ENTRIES / 2;

/// Whose read it is, which says how much room it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    /// A list somebody asks for.
    List,
    /// One record somebody asks for: a file is as large as it was uploaded.
    Record,
    /// What OneUptime reads for its own work, which nobody can ask to be less.
    OwnWork,
    /// What is asked of several projects at once, and not yet what is read there.
    AcrossProjects,
}

impl Read {
    const fn room(self) -> usize {
        match self {
            Self::List | Self::AcrossProjects => 256 * MIB,
            Self::Record | Self::OwnWork => 1024 * MIB,
        }
    }

    fn refusal(self) -> DbError {
        match self {
            Self::List => DbError::BadData(
                "One list may hold 256 MB, and this one holds more. Ask for fewer records at a time, or for fewer of their fields.".to_string(),
            ),
            Self::Record => DbError::BadData(
                "One record may hold 1 GB in an answer, and this one holds more. Ask for fewer of its fields.".to_string(),
            ),
            Self::OwnWork => DbError::Database(
                "OneUptime stopped reading records for its own work: they hold more than 1 GB, the most it reads at once.".to_string(),
            ),
            Self::AcrossProjects => DbError::BadData(
                "This request is too long to ask of so many projects at once. Filter by fewer values, or ask for one project at a time.".to_string(),
            ),
        }
    }
}

/// The room the records of one read have in memory, and what they have taken of it: counted
/// together however many statements the read makes.
#[derive(Debug, Clone)]
pub struct RecordMemory {
    read: Read,
    taken: Arc<AtomicUsize>,
}

impl RecordMemory {
    /// The room of a read of up to `limit` records made with `props`.
    pub(crate) fn of(props: &InteractionProps, limit: u32) -> Self {
        Self::of_read(match limit {
            _ if props.is_root => Read::OwnWork,
            1 => Read::Record,
            _ => Read::List,
        })
    }

    /// The room of what the server reads for its own work, and before it writes.
    pub(crate) fn of_own_work() -> Self {
        Self::of_read(Read::OwnWork)
    }

    fn of_read(read: Read) -> Self {
        Self {
            read,
            taken: Arc::default(),
        }
    }

    pub(crate) fn taken(&self) -> usize {
        self.taken.load(Ordering::Relaxed)
    }

    /// Counts `bytes` more, or refuses the read that has no room for them.
    pub(crate) fn take(&self, bytes: usize) -> Result<(), DbError> {
        let before = self.taken.fetch_add(bytes, Ordering::Relaxed);
        let taken = before.saturating_add(bytes);
        if taken > self.read.room() {
            return Err(self.read.refusal());
        }
        // The answer is written while its records are still there.
        answer_memory::hold(taken.saturating_mul(2)).map_err(|_| {
            DbError::ServiceUnavailable(
                "OneUptime is answering many large requests right now. Try again in a moment, or ask for fewer records at a time.".to_string(),
            )
        })
    }

    /// Back to the `taken` of before: what was read since is no longer held.
    pub(crate) fn back_to(&self, taken: usize) {
        self.taken.store(taken, Ordering::Relaxed);
    }
}

/// Refuses what is too long to ask of so many `projects` at once: for each of them, the `filter`
/// is copied, what it compares is given to the database, and the `fields` to select and to sort by
/// are gone through.
pub(crate) fn check_asked_of_projects(
    projects: usize,
    filter: &Map<String, Value>,
    fields: [Option<&Map<String, Value>>; 2],
) -> Result<(), DbError> {
    let named = fields.into_iter().flatten().map(bytes_of).sum::<usize>();
    let for_each = named.saturating_add(bytes_of(filter).saturating_mul(2));
    RecordMemory::of_read(Read::AcrossProjects).take(for_each.saturating_mul(projects))
}

/// What `record` takes in memory.
pub(crate) fn bytes_of(record: &Map<String, Value>) -> usize {
    let nodes = match record.len() {
        0 => 0,
        entries if entries <= NODE_ENTRIES => 1,
        entries => entries.div_ceil(FULL_NODE_ENTRIES),
    };
    let entries = record.iter();
    let held = entries.map(|(key, value)| key.len() + held_by(value));
    nodes * NODE_BYTES + held.sum::<usize>()
}

/// What `value` holds beside the place it stands in.
fn held_by(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(text) => text.len(),
        Value::Array(items) => {
            let held = items.iter().map(held_by).sum::<usize>();
            items.len() * size_of::<Value>() + held
        }
        Value::Object(fields) => bytes_of(fields),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_runtime::testing::answered;
    use serde_json::json;
    use std::sync::Barrier;

    fn record(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(fields) => fields,
            _ => Map::new(),
        }
    }

    #[test]
    fn a_record_takes_what_its_texts_lists_and_nodes_take() {
        assert_eq!(bytes_of(&Map::new()), 0);
        let long = "x".repeat(5000);
        assert_eq!(
            bytes_of(&record(json!({ "logs": long }))),
            NODE_BYTES + 4 + 5000
        );
        // A file's bytes: each is a number of a list, in a place of its own.
        let bytes: Vec<u8> = vec![7; 1000];
        assert_eq!(
            bytes_of(&record(json!({ "data": bytes }))),
            NODE_BYTES + 4 + 1000 * size_of::<Value>()
        );
        // A small object takes a whole node, however little it holds.
        let steps: Vec<Value> = (0..100).map(|n| json!({ "a": n })).collect();
        assert!(bytes_of(&record(json!({ "steps": steps }))) > 100 * NODE_BYTES);
        let wide: Map<String, Value> = (0..1000).map(|n| (n.to_string(), json!(n))).collect();
        assert!(bytes_of(&wide) > 1000 * (size_of::<String>() + size_of::<Value>()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn lists_that_are_read_at_the_same_time_share_their_memory() -> std::io::Result<()> {
        // What a request is refused with that reads a list of 250 MB while three others do.
        let all_have_read = Arc::new(Barrier::new(4));
        let read = move || {
            let list = RecordMemory::of(&InteractionProps::default(), 10);
            let refused = list.take(250 * MIB).err().map(|error| error.to_string());
            all_have_read.wait();
            json!(refused).to_string()
        };
        let (first, second, third, fourth) = tokio::join!(
            answered(read.clone()),
            answered(read.clone()),
            answered(read.clone()),
            answered(read)
        );
        let answers = [first?, second?, third?, fourth?].map(|answer| answer.body);
        let refused: Vec<_> = answers
            .iter()
            .filter(|refused| !refused.is_null())
            .collect();
        assert_eq!(refused, ["OneUptime is answering many large requests right now. Try again in a moment, or ask for fewer records at a time."]);
        Ok(())
    }

    #[test]
    fn a_list_has_less_room_than_one_record_and_the_servers_own_reads() -> Result<(), DbError> {
        let somebody = InteractionProps::default();
        let list = RecordMemory::of(&somebody, 10);
        list.take(200 * MIB)?;
        let before = list.taken();
        list.take(56 * MIB)?;
        let refused = list.clone().take(1).map_err(|error| error.to_string());
        assert_eq!(
            refused,
            Err("One list may hold 256 MB, and this one holds more. Ask for fewer records at a time, or for fewer of their fields.".to_string())
        );
        // What is no longer held makes room again.
        list.back_to(before);
        list.take(50 * MIB)?;

        for (reader, limit) in [(somebody, 1), (InteractionProps::root(), 10_000)] {
            let memory = RecordMemory::of(&reader, limit);
            memory.take(1000 * MIB)?;
            let refused = memory.take(25 * MIB).map_err(|error| error.to_string());
            assert!(refused.is_err_and(|words| words.contains("1 GB")));
        }
        Ok(())
    }
}
