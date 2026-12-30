//! What a cloud connection's reads can tell of each account it reads (#18849), kept in the
//! connection's read state (`CloudConnection.pullState`) by the reads, and asked before a
//! resource nothing was seen of is archived.
//!
//! What could not be read is not gone. A read that failed, an account it was refused or a type
//! it got no answer for says nothing of what is there, so only what was read is kept here:
//! nothing in it moves on while an account cannot be read.

use chrono::{DateTime, Duration, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Where the read state keeps it: by the account's id in its cloud, in lower case.
pub const ACCOUNT_READS_KEY: &str = "accountReads";

/// An account not read for longer than this is read anew: the days in which nothing was seen of
/// a resource count from then.
const LONGEST_PAUSE: Duration = Duration::days(1);
/// What one listing brings is written within this long, by the clocks of two machines.
const ONE_LISTING: Duration = Duration::minutes(5);

/// What the reads can tell of one account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AccountReads {
    /// Since when its metrics are read, with no pause longer than a day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_since: Option<DateTime<Utc>>,
    /// When its metrics were last read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_at: Option<DateTime<Utc>>,
    /// When its resources were last listed to the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed_at: Option<DateTime<Utc>>,
    /// The types that listing got no answer for, in lower case.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub types_not_listed: Vec<String>,
    /// Since when the connection does not read it any more, as its settings or its organization
    /// say: an account taken out, not one that cannot be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_at: Option<DateTime<Utc>>,
}

impl AccountReads {
    /// Its metrics were read at `now`.
    pub fn metrics_read(&mut self, now: DateTime<Utc>) {
        let now = now.trunc_subsecs(3);
        let went_on = self.read_at.is_some_and(|at| now - at <= LONGEST_PAUSE);
        if !went_on || self.read_since.is_none() {
            self.read_since = Some(now);
        }
        self.read_at = Some(now);
        self.left_at = None;
    }

    /// Its resources were listed to the end at `now`, but those of `types_not_listed`, which the
    /// cloud gave no answer for.
    pub fn listed(&mut self, now: DateTime<Utc>, types_not_listed: &[String]) {
        self.listed_at = Some(now.trunc_subsecs(3));
        self.types_not_listed = types_not_listed
            .iter()
            .map(|resource_type| resource_type.to_lowercase())
            .collect();
        self.types_not_listed.sort();
        self.types_not_listed.dedup();
        self.left_at = None;
    }

    /// When it was last read, its metrics or its resources.
    pub fn last_read(&self) -> Option<DateTime<Utc>> {
        self.read_at.max(self.listed_at)
    }

    /// A resource only its metrics know is gone when it was last seen before this: the account
    /// was read for `days` since. None while it was not.
    pub fn silent_before(&self, days: Duration) -> Option<DateTime<Utc>> {
        let before = self.read_at? - days;
        (self.read_since? <= before).then_some(before)
    }

    /// A resource a listing had is not in the last one when it was last listed before this.
    pub fn unlisted_before(&self) -> Option<DateTime<Utc>> {
        self.listed_at.map(|at| at - ONE_LISTING)
    }
}

/// What a read state keeps of each account. An entry that cannot be read is none.
pub fn account_reads_of(state: &Map<String, Value>) -> BTreeMap<String, AccountReads> {
    state
        .get(ACCOUNT_READS_KEY)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(account, reads)| {
            let reads = serde_json::from_value(reads.clone()).ok()?;
            Some((account.clone(), reads))
        })
        .collect()
}

/// Puts what is known of each account into a read state.
pub fn put_account_reads(
    state: &mut Map<String, Value>,
    accounts: &BTreeMap<String, AccountReads>,
) -> Result<(), serde_json::Error> {
    state.insert(
        ACCOUNT_READS_KEY.to_string(),
        serde_json::to_value(accounts)?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEEK: Duration = Duration::days(7);

    fn day(day: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::days(20_000 + day)
    }

    #[test]
    fn a_week_counts_while_the_account_is_read() {
        let mut account = AccountReads::default();
        assert_eq!(account.silent_before(WEEK), None);
        for hour in 0..=7 * 24 {
            account.metrics_read(day(0) + Duration::hours(hour));
        }
        // Read for seven days: what was last seen before them is gone.
        assert_eq!(account.silent_before(WEEK), Some(day(0)));

        // Not read for eight days, then read again: the week starts anew.
        account.metrics_read(day(15));
        assert_eq!(account.silent_before(WEEK), None);
        for hour in 1..=7 * 24 {
            account.metrics_read(day(15) + Duration::hours(hour));
        }
        assert_eq!(account.silent_before(WEEK), Some(day(15)));
    }

    #[test]
    fn a_resource_the_last_listing_had_is_never_before_it() {
        let listed_at = day(3) + Duration::nanoseconds(123_456_789);
        let mut account = AccountReads::default();
        assert_eq!(account.unlisted_before(), None);
        account.listed(listed_at, &["AWS::S3::Bucket".to_string()]);
        assert_eq!(account.types_not_listed, ["aws::s3::bucket"]);
        // A row keeps the time to the microsecond, or that of its database.
        let before = account.unlisted_before().unwrap_or(listed_at);
        assert!(before < listed_at.trunc_subsecs(6) - Duration::seconds(30));
        // The listing half an hour earlier is another one.
        assert!(listed_at - Duration::minutes(30) < before);
        account.listed(day(4), &[]);
        assert!(account.types_not_listed.is_empty());
    }

    #[test]
    fn a_state_keeps_what_is_known_of_each_account() -> Result<(), serde_json::Error> {
        let mut account = AccountReads::default();
        account.metrics_read(day(1) + Duration::nanoseconds(123_456_789));
        account.listed(day(1), &["A".to_string(), "a".to_string()]);
        let accounts = BTreeMap::from([("111122223333".to_string(), account)]);
        let mut state = Map::from_iter([("cursors".to_string(), Value::from(1))]);
        assert!(account_reads_of(&state).is_empty());
        put_account_reads(&mut state, &accounts)?;
        assert_eq!(account_reads_of(&state), accounts);
        assert_eq!(state.get("cursors"), Some(&Value::from(1)));

        // An entry of another shape tells nothing, and leaves the others.
        if let Some(kept) = state
            .get_mut(ACCOUNT_READS_KEY)
            .and_then(Value::as_object_mut)
        {
            kept.insert("other".to_string(), serde_json::json!({ "readAt": "soon" }));
        }
        assert_eq!(account_reads_of(&state), accounts);
        Ok(())
    }
}
