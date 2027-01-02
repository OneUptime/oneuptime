//! What the texts of the incidents and alerts that are opened at the same time hold in memory
//! together.
//!
//! A text may name 16 MB of what its check read, and is there several times while its record is
//! written. A server opens the records of a hundred checks at once. Each holds a little, which is
//! all that nearly every record needs, and takes the rest from what all of them share. When nothing
//! is left there, a text has the values that fit into the little and says at its end that some are
//! left out: whoever is paged is paged now, not once there is memory.

use ou_config::{TextRoom, MAX_FILLED_MB};
use ou_runtime::shared_memory::{AllHeld, MemoryShare, SharedMemory};
use ou_runtime::turns::set_apart;

const MIB: usize = 1024 * 1024;

/// What each record holds at once: all copies of a description and notes of 1 MB each.
const OWN_MB: usize = 24;

/// What the records of this process hold together, each beyond its own.
static OF_ALL_RECORDS: SharedMemory = SharedMemory::of_megabytes(OWN_MB, 512);

/// The rooms in which a text is filled in, in MB, each when its values did not fit into the one
/// before. There is always memory for the first.
const ROOMS_MB: [usize; 3] = [1, 4, MAX_FILLED_MB];

/// How often the texts of a record are there at the same time while it is written, for its hooks,
/// for PostgreSQL and for what that answers
/// (`an_incident_with_long_texts_is_written_within_the_memory_held_for_them`).
const COPIES: usize = 11;

/// What the texts of one record hold, until it is written.
#[derive(Debug)]
pub(crate) struct TextMemory {
    share: MemoryShare,
    /// How long the texts are that were filled in for it.
    kept: usize,
}

impl Default for TextMemory {
    fn default() -> Self {
        Self::of(&OF_ALL_RECORDS)
    }
}

impl TextMemory {
    /// What the texts of one record hold of `all`.
    fn of(all: &'static SharedMemory) -> Self {
        Self {
            share: all.share(),
            kept: 0,
        }
    }

    /// What the record needs with `more` text.
    fn with(&self, more: usize) -> usize {
        self.kept.saturating_add(more).saturating_mul(COPIES)
    }

    /// The text that `fill` writes, in as much room as it takes and there is memory for. It is
    /// written again in more room when it did not fit, so `fill` may do nothing else.
    pub(super) fn fill(&mut self, fill: impl Fn(&TextRoom) -> String) -> String {
        let [first, larger @ ..] = ROOMS_MB.map(TextRoom::of_megabytes);
        let mut text = fill(&first);
        let mut is_whole = first.check().is_ok();
        for (room, megabytes) in larger.iter().zip(&ROOMS_MB[1..]) {
            if is_whole {
                break;
            }
            let needed = self.with(megabytes * MIB);
            if self.share.hold_at_least(needed).is_err() {
                tracing::warn!("Values are left out of the text of an incident or alert: others that open now hold the memory there is for them");
                break;
            }
            // To write so much takes a while, in which others need this thread.
            text = set_apart(|| fill(room));
            is_whole = room.check().is_ok();
        }
        self.kept = self.kept.saturating_add(text.len());
        self.share.give_back_to(self.with(0));
        text
    }

    /// What a record holds whose texts were filled in before, `bytes` of them.
    ///
    /// # Errors
    /// When others hold what it needs.
    pub(crate) fn of_filled_in(bytes: usize) -> Result<Self, AllHeld> {
        let mut memory = Self {
            kept: bytes,
            ..Self::default()
        };
        memory.share.hold_at_least(memory.with(0))?;
        Ok(memory)
    }

    /// From now on the record has these, and nothing else of what was filled in for it.
    pub(super) fn keep(&mut self, texts: &[&str]) {
        self.kept = texts.iter().map(|text| text.len()).sum();
        self.share.give_back_to(self.with(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record_text::{render_text_in, Json};
    use crate::records::formatting::{words_of_record, RecordWords};
    use crate::records::series_pass::About;
    use crate::records::{
        MonitorIdentity, MonitorRecordResources, Opening, RecordKind, SeriesToOpen,
    };
    use ou_runtime::testing::OtherWork;
    use serde_json::{json, Map};
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the records of a test's own share.
    fn memory(shared_mb: usize) -> &'static SharedMemory {
        Box::leak(Box::new(SharedMemory::of_megabytes(OWN_MB, shared_mb)))
    }

    /// An incident of an API monitor whose description and notes each name so many times the
    /// answer of 500 kB that its target gave.
    fn words(times: usize, memory: &mut TextMemory) -> Option<RecordWords> {
        let monitor = MonitorIdentity {
            monitor_type: "API".to_string(),
            ..MonitorIdentity::default()
        };
        let text = "{{responseBody}}".repeat(times);
        let template = json!({
            "title": "{{responseBody}}",
            "description": text,
            "remediationNotes": text,
        });
        let opening = Opening {
            monitor: &monitor,
            monitor_id: Uuid::nil(),
            project_id: Uuid::nil(),
            criteria: &Map::new(),
            root_cause: "",
            check: &json!({ "responseBody": "x".repeat(500_000) }),
            resources: &MonitorRecordResources::default(),
        };
        let about = About::One(SeriesToOpen::new(None, None, None, ""));
        words_of_record(
            RecordKind::Incident,
            &opening,
            template.as_object()?,
            &about,
            memory,
        )
    }

    fn length(words: &RecordWords) -> usize {
        words.description.len() + words.notes.as_deref().unwrap_or_default().len()
    }

    /// A server opens the records of many checks at once, and somebody may have their target answer
    /// all of them at the same moment.
    #[test]
    fn what_the_texts_of_many_records_at_once_hold_has_a_limit() -> TestResult {
        let all = memory(256);
        let mut are_written = Vec::new();
        for _ in 0..12 {
            let mut memory = TextMemory::of(all);
            let words = words(32, &mut memory).ok_or("the words of an incident")?;
            are_written.push((words, memory));
        }
        // What is shared, the one that may go beyond it, and what each has at once.
        let limit = (256 + 2 * MAX_FILLED_MB * COPIES + 12 * OWN_MB) * MIB / COPIES;
        let held: usize = are_written.iter().map(|(words, _)| length(words)).sum();
        assert!(held <= limit, "{} MB", held / MIB);

        // The first has all it names. The last says that it has not.
        let whole = 2 * 32 * 500_000;
        let [(first, _), .., (last, _)] = &are_written[..] else {
            return Err("twelve incidents".into());
        };
        assert_eq!(length(first), whole);
        for text in [&last.description, last.notes.as_ref().ok_or("notes")?] {
            let has = text.matches("{{responseBody}}").count();
            assert_eq!(has, 30, "{} characters", text.len());
            assert!(text.ends_with("to fill in all of them takes more than 1 MB of text."));
        }
        // Once they are written there is memory for the next one.
        drop(are_written);
        let next = words(32, &mut TextMemory::of(all)).ok_or("the words of an incident")?;
        assert_eq!(length(&next), whole);
        Ok(())
    }

    /// Nearly every text fits into what each record has: nobody else can take that.
    #[test]
    fn a_short_text_is_whole_whatever_others_hold() -> TestResult {
        let all = memory(0);
        let mut others = all.share();
        others.hold_at_least(1024 * MIB)?;
        let words = words(2, &mut TextMemory::of(all)).ok_or("the words of an incident")?;
        assert_eq!(length(&words), 2 * 2 * 500_000);
        assert_eq!(
            words.title.len(),
            crate::record_text::MAX_RECORD_TITLE_LENGTH
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_a_long_text_is_filled_in() -> TestResult {
        let fills = async {
            let others = OtherWork::begin();
            let map = Json::from(&json!({ "log": "x".repeat(500_000) }));
            let text = "{{log}}".repeat(32);
            let all = memory(512);
            let fill = || async {
                let mut memory = TextMemory::of(all);
                memory.fill(|room| render_text_in(&text, &map, room)).len()
            };
            assert!(others.goes_on_during(fill).await);
        };
        Ok(tokio::spawn(fills).await?)
    }
}
