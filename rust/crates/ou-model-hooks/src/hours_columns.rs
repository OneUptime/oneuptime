//! The hours a record keeps in two of its columns: its windows, and the time zone whose clock
//! they are on. A write is held to the days its windows name on that clock (#11522), and a zone
//! written by itself keeps the hours on it: 09:00 to 17:00 in London is 09:00 to 17:00 in New
//! York.

use crate::js;
use crate::weekly_windows::{
    hold_value_to_its_days, known_zone, windows_held_before, RestrictionTimes, WrittenWindowsCheck,
};
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;

/// The columns, and what a write to them is refused in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HoursColumns {
    /// The column of the windows.
    pub(crate) hours: &'static str,
    /// The column of their time zone.
    pub(crate) timezone: &'static str,
    /// Whose time zone it is, in a refusal: "the rule's".
    pub(crate) timezone_owner: &'static str,
    /// What a refusal says a window is, in a sentence of its own.
    pub(crate) days_rule: &'static str,
    /// The refusal of windows without their days, written to records in different time zones.
    pub(crate) days_differ: &'static str,
    /// The refusal of a time zone written to records with different hours.
    pub(crate) hours_differ: &'static str,
}

impl HoursColumns {
    /// The time zone `record` names, if it is a text.
    pub(crate) fn timezone_of<'a>(&self, record: &'a PgRow) -> Option<&'a str> {
        record.get(self.timezone).and_then(Value::as_str)
    }

    /// The hours `record` names, but for null.
    pub(crate) fn hours_of(&self, record: &PgRow) -> Option<Value> {
        let hours = record.get(self.hours);
        hours.filter(|hours| !hours.is_null()).cloned()
    }

    /// The time zone an update writes without the hours, when OneUptime knows it: they move to
    /// its clock.
    pub(crate) fn zone_to_move_to(&self, written: &PgRow) -> Option<String> {
        self.timezone_of(written)
            .filter(|zone| known_zone(Some(zone)).is_some() && !written.contains_key(self.hours))
            .map(str::to_string)
    }

    /// Hours held to the days their windows name on a zone's clock, as they are to be stored:
    /// their type under its one name, whichever spelling a write gave it, or read from the hours
    /// when it gave none. In no zone OneUptime knows they are on no clock to hold them to.
    pub(crate) fn hold(
        &self,
        hours: &Value,
        timezone: Option<&str>,
        held_before: &[Value],
    ) -> Result<Value, DbError> {
        let held = if known_zone(timezone).is_none() {
            hours.clone()
        } else {
            hold_value_to_its_days(
                hours,
                &WrittenWindowsCheck {
                    timezone,
                    held_before,
                    field: self.hours,
                    timezone_owner: self.timezone_owner,
                    days_rule: self.days_rule,
                },
            )?
        };
        Ok(RestrictionTimes::read(Some(&held)).map_or(held, |hours| hours.to_json()))
    }

    /// The hours an update writes, held to their days in each record's zone - the one written,
    /// else the one it has - but for the windows it holds already. One value is written to every
    /// record, so a day left out that reads otherwise in another of their zones is named, not
    /// guessed.
    pub(crate) fn hold_written(
        &self,
        written: &mut PgRow,
        records: &[PgRow],
        hours: &Value,
    ) -> Result<(), DbError> {
        let mut to_store: Option<Value> = None;
        for record in records {
            let had = self.timezone_of(record);
            let zone = if written.contains_key(self.timezone) {
                self.timezone_of(written)
            } else {
                had
            };
            let held_before = windows_held_before(record.get(self.hours), had, zone);
            let held = self.hold(hours, zone, &held_before)?;
            if to_store.as_ref().is_some_and(|stored| *stored != held) {
                return Err(DbError::BadData(self.days_differ.to_string()));
            }
            to_store = Some(held);
        }
        if let Some(held) = to_store {
            written.insert(self.hours.to_string(), held);
        }
        Ok(())
    }

    /// A new zone written by itself: each record's hours keep their days and their times of day
    /// on its clock, as the form moves them. A record with no hours, or in no zone OneUptime
    /// knew, keeps what it has. One value is written to every record, so records whose hours
    /// would move apart are refused, to be changed one at a time.
    pub(crate) fn keep_on_the_clock(
        &self,
        written: &mut PgRow,
        records: &[PgRow],
        zone: &str,
    ) -> Result<(), DbError> {
        let moved: Vec<Option<RestrictionTimes>> = records
            .iter()
            .map(|record| {
                let hours = RestrictionTimes::read(record.get(self.hours))?;
                let had = self
                    .timezone_of(record)
                    .filter(|had| js::trim(had) != js::trim(zone));
                Some(hours.moved_to(known_zone(had)?, known_zone(Some(zone))?))
            })
            .collect();
        let first = moved.first().cloned().flatten();
        if moved.iter().any(|hours| *hours != first) {
            return Err(DbError::BadData(self.hours_differ.to_string()));
        }
        if let Some(hours) = first {
            written.insert(self.hours.to_string(), hours.to_json());
        }
        Ok(())
    }
}
