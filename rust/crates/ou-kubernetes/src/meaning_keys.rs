//! Keys that name their meaning (Node's `Types/MeaningKeys`): a key of the Dashboard's
//! locales is its English text, so a word that means two things takes a key of its own -
//! the word, then what it means in brackets, "Capabilities (Linux capabilities)" - which
//! English reads as the word alone. The scoring writes a control's title as English
//! reads it, for the API and the exports.

/// `MEANING_KEYS`, in Node's order.
pub const MEANING_KEYS: [&str; 49] = [
    "Bold (text formatting)",
    "Open (status)",
    "Open (invoice status)",
    "Open (pull request)",
    "Deleted (invoice status)",
    "Undefined (invoice status)",
    "Created (import result)",
    "Screen (app screen)",
    "View (database object)",
    "Table (database object)",
    "Change (schema change)",
    "Test (dbt test)",
    "Test (environment)",
    "Array (storage array)",
    "From (range start)",
    "To (range end)",
    "Expired (threat indicator)",
    "Expired (rule exception)",
    "Upcoming (rule exception)",
    "Expired (block)",
    "Not fetched yet (OAuth token)",
    "Valid (OAuth token)",
    "Not fetched yet (calendar feed)",
    "Waiting (device manager connection)",
    "Catching up (device manager connection)",
    "Failing (device manager connection)",
    "Insights (explorer analytics)",
    "Missed (target)",
    "Children (people)",
    "Recipients (of data)",
    "Write (own words)",
    "What it is (store identity)",
    "Call (phone call)",
    "Push (push notification)",
    "Read (message status)",
    "Free (storage space)",
    "Capabilities (Linux capabilities)",
    "Model (hardware model)",
    "Monthly (budget period)",
    "Quarterly (budget period)",
    "Yearly (budget period)",
    "Aggregate (disk aggregate)",
    "Aggregates (disk aggregates)",
    "Unassigned (disk not owned by a node)",
    "Up (port link)",
    "Down (port link)",
    "Georgia (US state)",
    "Override (health rule)",
    "Tag (cloud tag)",
];

/// `getWordOfMeaningKey`: a listed key's word - its text before " (" and its meaning -
/// or `None` for any other text. Every listed key matches `MEANING_KEY_PATTERN`
/// (`/^(\S(?:.*\S)?) \(([^()]+)\)$/`), whose meaning holds no bracket, so its word
/// ends at the last " (".
pub fn get_word_of_meaning_key(text: &str) -> Option<&str> {
    if text.is_empty() || !MEANING_KEYS.contains(&text) {
        return None;
    }
    text.rfind(" (").and_then(|at| text.get(..at))
}

/// `withMeaningKeyAsItsWord`: a meaning key as its word, any other text as it is.
pub fn with_meaning_key_as_its_word(text: &str) -> &str {
    get_word_of_meaning_key(text).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meaning_key_reads_as_its_word_and_any_other_text_as_it_is() {
        assert_eq!(
            with_meaning_key_as_its_word("Capabilities (Linux capabilities)"),
            "Capabilities"
        );
        assert_eq!(
            with_meaning_key_as_its_word("Not fetched yet (OAuth token)"),
            "Not fetched yet"
        );
        assert_eq!(
            with_meaning_key_as_its_word("Capabilities (Restricted)"),
            "Capabilities (Restricted)"
        );
        assert_eq!(
            with_meaning_key_as_its_word("Description (optional)"),
            "Description (optional)"
        );
        assert_eq!(with_meaning_key_as_its_word(""), "");
        assert_eq!(get_word_of_meaning_key(""), None);
        for key in MEANING_KEYS {
            let word = get_word_of_meaning_key(key).unwrap_or_default();
            assert!(
                !word.is_empty() && key.starts_with(word) && key.ends_with(')'),
                "{key}"
            );
        }
    }
}
