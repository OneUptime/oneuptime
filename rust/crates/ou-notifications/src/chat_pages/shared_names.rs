//! Records that share a name, told apart where a chat lists them (Node's `SharedNameMarks` and
//! `WorkspaceSharedNames`): two "Primary" schedules read "Primary · Berlin office" and "Primary ·
//! Created Nov 5, 2026".
//!
//! Each twin shows its own description when no other has the same, else the day it was made, else
//! the moment, when they were made the same day - in the words, the zone and the clock of the
//! person the list is for.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ou_db_pg::unique_constraints::{normalize_name, normalize_unique_name_key};
use ou_i18n::dates::{Clock, DateShape};
use ou_i18n::ServerTranslator;
use ou_markdown::{cut_to_length, fit_text_to_length, utf16_len};
use sqlx::PgPool;
use uuid::Uuid;

use super::people::id_of;
use super::{text_of, Row};
use ou_i18n::node_dates::{date_in_timezone, prefers_twelve_hour};

/// The longest a choice's label is: Slack shows 75 characters of an option.
pub(super) const MAX_LABEL_LENGTH: usize = 75;

/// How much of a description a team's or a policy's label shows: about half of it, so the name
/// keeps the other half.
pub(super) const DESCRIPTION_LENGTH: usize = 36;

/// A schedule's shows less, since it also says who is on call.
pub(super) const SCHEDULE_DESCRIPTION_LENGTH: usize = 24;

/// The fewest characters a name is cut to before the end of its label is cut instead.
const SHORTEST_NAME: usize = 8;

const ELLIPSIS: &str = "…";

/// Whom a list's dates are written for.
#[derive(Debug, Default)]
pub(super) struct Reader {
    language: Option<String>,
    timezone: Option<String>,
    clock_format: Option<String>,
}

impl Reader {
    /// The language, zone and clock on the person's account: English and UTC when they chose
    /// none, or when they cannot be read.
    pub(super) async fn read(pool: &PgPool, user_id: Uuid) -> Self {
        let account: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "language", "timezone", "clockFormat" FROM "User" WHERE "_id" = $1"#,
        )
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .unwrap_or_else(|error| {
            tracing::debug!(%error, "Could not read how a person reads dates.");
            None
        });
        let (language, timezone, clock_format) = account.unwrap_or_default();
        Self {
            language,
            timezone,
            clock_format,
        }
    }

    fn date(&self, at: DateTime<Utc>, shape: DateShape) -> String {
        let language = self.translator().language();
        date_in_timezone(
            at,
            self.timezone.as_deref().unwrap_or("UTC"),
            shape,
            language,
        )
    }

    fn day(&self, at: DateTime<Utc>) -> String {
        self.date(at, DateShape::DAY)
    }

    fn moment(&self, at: DateTime<Utc>) -> String {
        let clock = Clock::twelve_hour(prefers_twelve_hour(self.clock_format.as_deref()));
        self.date(at, DateShape::day_and_time(clock))
    }

    fn translator(&self) -> ServerTranslator {
        ServerTranslator::for_reader(self.language.as_deref())
    }

    /// What stands between a name and what sets it apart. Persian's zero is a dot, so there it is
    /// a bullet.
    fn separator(&self) -> &'static str {
        if self.translator().language() == "fa" {
            " • "
        } else {
            " · "
        }
    }
}

/// A record of a name others may have too.
struct Twin {
    id: Uuid,
    key: String,
    description: String,
    created_at: Option<DateTime<Utc>>,
}

/// The twins among `rows`: the records of one kind whose names read as one name.
fn twins(rows: &[Row], description_length: usize) -> Vec<Twin> {
    let mut all: Vec<Twin> = rows
        .iter()
        .filter_map(|row| {
            let key = normalize_unique_name_key(text_of(row, "name")?);
            Some(Twin {
                id: id_of(row)?,
                key,
                description: short_description(
                    text_of(row, "description").unwrap_or_default(),
                    description_length,
                ),
                created_at: text_of(row, "createdAt")
                    .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                    .map(|at| at.with_timezone(&Utc)),
            })
        })
        .collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for twin in &all {
        *counts.entry(twin.key.clone()).or_default() += 1;
    }
    all.retain(|twin| counts.get(&twin.key).is_some_and(|count| *count > 1));
    all
}

/// Whether any two of the records have one name.
pub(super) fn has_twins(rows: &[Row]) -> bool {
    !twins(rows, DESCRIPTION_LENGTH).is_empty()
}

/// What sets each record of `rows` apart from the others of its name, by its id: with what
/// stands before it. Nothing for a record whose name no other has.
pub(super) fn details(
    rows: &[Row],
    reader: &Reader,
    description_length: usize,
) -> HashMap<Uuid, String> {
    let twins = twins(rows, description_length);
    twins
        .iter()
        .filter_map(|twin| {
            let others = || {
                twins
                    .iter()
                    .filter(|other| other.key == twin.key && other.id != twin.id)
            };
            let description = twin.description.to_lowercase();
            let is_its_own = others().all(|other| other.description.to_lowercase() != description);
            let detail = if !description.is_empty() && is_its_own {
                twin.description.clone()
            } else {
                let at = twin.created_at?;
                let day = reader.day(at);
                let same_day = others()
                    .filter_map(|other| other.created_at)
                    .any(|other| reader.day(other) == day);
                let date = if same_day { reader.moment(at) } else { day };
                reader
                    .translator()
                    .translate_template("Created {{date}}", &[("date", &date)])
            };
            Some((
                twin.id,
                format!("{}{}", reader.separator(), normalize_name(&detail)),
            ))
        })
        .collect()
}

/// A description on one line, cut after a word past `length` characters.
fn short_description(description: &str, length: usize) -> String {
    let text = normalize_name(description);
    if utf16_len(&text) <= length {
        return text;
    }
    let cut = cut_to_length(&text, length);
    let kept = match cut.rfind(' ') {
        Some(space) if utf16_len(&cut[..space]) > length / 2 => &cut[..space],
        _ => cut,
    };
    format!("{}{ELLIPSIS}", kept.trim_end())
}

/// A choice's label: its name, then `after` - what sets it apart, who is on call - in as many
/// characters as a chat shows. The name is cut first.
pub(super) fn label(name: &str, after: &str) -> String {
    let name = normalize_name(name);
    let room = MAX_LABEL_LENGTH.saturating_sub(utf16_len(after));
    let short = fit_text_to_length(&name, room.max(SHORTEST_NAME), ELLIPSIS);
    fit_text_to_length(&format!("{short}{after}"), MAX_LABEL_LENGTH, ELLIPSIS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: u128, name: &str, description: &str, created_at: &str) -> Row {
        let row = json!({
            "_id": Uuid::from_u128(id).to_string(),
            "name": name,
            "description": description,
            "createdAt": created_at,
        });
        row.as_object().cloned().unwrap_or_default()
    }

    fn told_apart(rows: &[Row], reader: &Reader) -> Vec<Option<String>> {
        let details = details(rows, reader, SCHEDULE_DESCRIPTION_LENGTH);
        rows.iter()
            .map(|row| details.get(&id_of(row)?).cloned())
            .collect()
    }

    fn detail(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn records_of_one_name_are_told_apart() {
        let rows = [
            row(
                1,
                "Primary",
                "The Berlin office, Monday to Friday",
                "2026-11-05T17:30:00.000Z",
            ),
            row(2, " primary ", "", "2026-11-05T18:45:00.000Z"),
            row(3, "PRIMARY", "", "2026-11-05T19:00:00.000Z"),
            row(4, "Primary", "", "2026-11-06T09:00:00.000Z"),
            row(5, "Secondary", "", "2026-11-06T09:00:00.000Z"),
        ];
        assert!(has_twins(&rows));
        assert_eq!(
            told_apart(&rows, &Reader::default()),
            [
                detail(" · The Berlin office,…"),
                detail(" · Created Nov 5, 2026, 6:45 PM UTC"),
                detail(" · Created Nov 5, 2026, 7:00 PM UTC"),
                detail(" · Created Nov 6, 2026"),
                None,
            ]
        );
        assert!(!has_twins(&rows[4..]));
    }

    #[test]
    fn dates_are_the_reader_s() {
        let rows = [
            row(1, "Primary", "The same", "2026-11-05T17:30:00.000Z"),
            row(2, "Primary", "the same", "2026-11-05T23:45:00.000Z"),
        ];
        let german = Reader {
            language: Some("de".to_owned()),
            timezone: Some("Europe/Berlin".to_owned()),
            clock_format: Some("24-hour".to_owned()),
        };
        // The second was made on the next day in Berlin.
        assert_eq!(
            told_apart(&rows, &german),
            [
                detail(" · Erstellt am 5. Nov. 2026"),
                detail(" · Erstellt am 6. Nov. 2026"),
            ]
        );
    }

    #[test]
    fn a_name_is_cut_before_what_follows_it() {
        let after = " (Ada Lovelace on call now)";
        assert_eq!(
            label(" Primary\n", after),
            "Primary (Ada Lovelace on call now)"
        );
        let long = label(&"Payments ".repeat(20), after);
        assert_eq!(utf16_len(&long), MAX_LABEL_LENGTH);
        assert!(
            long.ends_with("Payments Pa… (Ada Lovelace on call now)"),
            "{long}"
        );
        // The end of a label is cut only when the name is as short as it gets.
        let long = label("Payments platform", &format!(" ({})", "x".repeat(80)));
        assert_eq!(utf16_len(&long), MAX_LABEL_LENGTH);
        assert!(long.starts_with("Payment… (xx"), "{long}");
        assert!(long.ends_with("x…"), "{long}");
    }
}
