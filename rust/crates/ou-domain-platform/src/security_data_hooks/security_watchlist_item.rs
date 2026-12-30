//! `SecurityWatchlistItem` model hooks (`SecurityWatchlistItemService.ts`): the values of the
//! watchlists a team keeps, each checked against what its list holds
//! (`getSecurityWatchlistValueProblem` of `Types/SecurityEvent/SecurityWatchlist.ts`), held once a
//! list whatever the case, and a list at most [`VALUES_MAX`] values ([`PATTERN_VALUES_MAX`] of
//! them patterns, [`RANGE_VALUES_MAX`] ranges). A value may be given the moment it leaves its
//! list - one still to come when it is written.
//!
//! A list that follows a threat intel feed takes no value of anyone's: the feed keeps its values.
//! A list read from an address takes none by hand: its reads keep them, so a person neither
//! changes nor deletes one, while OneUptime's own changes and deletes - a read of the address
//! that replaces the list, a value whose moment to leave has come - pass. The list's own count
//! (`SecurityWatchlist.valueCount`) is read again after every write that touches it.

use super::common::{date_of, id_of, now, select, table, text_of};
use crate::detection_rule_exceptions::is_exception_cidr;
use crate::security_signals::entities::is_ip_address;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_security::log_parsers::js::js_trim;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// The most values one list holds (`SECURITY_WATCHLIST_VALUES_MAX`).
pub const VALUES_MAX: usize = 5000;
/// The most values with `*` one list holds (`SECURITY_WATCHLIST_PATTERN_VALUES_MAX`).
pub const PATTERN_VALUES_MAX: usize = 100;
/// The most address ranges one list holds (`SECURITY_WATCHLIST_RANGE_VALUES_MAX`).
pub const RANGE_VALUES_MAX: usize = 100;
/// The longest value (`SECURITY_WATCHLIST_VALUE_MAX_LENGTH`).
const VALUE_MAX_LENGTH: usize = 256;
/// The longest note (`SECURITY_WATCHLIST_NOTE_MAX_LENGTH`).
const NOTE_MAX_LENGTH: usize = 500;
/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// A list that follows a threat intel feed (`SecurityWatchlistSource.ThreatIntelFeed`).
const SOURCE_FEED: &str = "Threat Intel Feed";
/// A list read from an address (`SecurityWatchlistSource.Url`).
const SOURCE_URL: &str = "URL";
/// A list of IP addresses (`SecurityEntityType.IpAddress`).
const IP_ADDRESS: &str = "IP Address";
/// A list of file hashes (`SecurityEntityType.FileHash`).
const FILE_HASH: &str = "File Hash";
/// Any run of characters (`SECURITY_WATCHLIST_WILDCARD`).
const WILDCARD: char = '*';
/// A value's list, under its id column and its relation.
const WATCHLIST_KEYS: [&str; 2] = ["securityWatchlistId", "securityWatchlist"];

/// The words of the rules the form, the import and the API share (`SECURITY_WATCHLIST_MESSAGES`),
/// and of the service's own refusals.
pub mod messages {
    /// A value on no list, or on one that is not there.
    pub const CHOOSE_WATCHLIST: &str = "Choose the watchlist the value goes on.";
    /// A value for a list that follows a feed.
    pub const KEPT_BY_FEED: &str = "This watchlist follows a threat intel feed, which keeps its values. To keep values by hand, create a watchlist of your own.";
    /// A value of a list read from an address, written by hand (`keptByUrl`).
    pub const KEPT_BY_URL: &str = "This watchlist is read from an address, which keeps its values. To keep values by hand, create a watchlist of your own.";
    /// No value (`enterValue`).
    pub const ENTER_VALUE: &str = "Enter a value.";
    /// A value of only `*` (`loneWildcard`).
    pub const LONE_WILDCARD: &str = "A value of only * would match everything.";
    /// A value too long (`valueTooLong`).
    pub const VALUE_TOO_LONG: &str = "A value is at most 256 characters.";
    /// A value of more than one line, or with a tab (`valueNotOneLine`).
    pub const VALUE_NOT_ONE_LINE: &str = "A value is one line, without tabs.";
    /// A value of an address list that is no address, range or pattern (`notAnAddress`).
    pub const NOT_AN_ADDRESS: &str =
        "Enter an IP address, a range such as 10.20.0.0/16, or a pattern with *.";
    /// A value of a hash list that is no hash (`notAHash`).
    pub const NOT_A_HASH: &str = "Enter an MD5, SHA-1, SHA-256 or SHA-512 hash.";
    /// A note too long (`noteTooLong`).
    pub const NOTE_TOO_LONG: &str = "A note is at most 500 characters.";
    /// A moment to leave the list that is no date (`expiryNotADate`).
    pub const EXPIRY_NOT_A_DATE: &str = "Enter when the value leaves the list, or leave it empty.";
    /// A moment to leave the list that has come (`expiryPassed`).
    pub const EXPIRY_PASSED: &str =
        "A value leaves its list in the future. To take one off now, delete it.";
    /// A list past its values (`tooManyValues`).
    pub const TOO_MANY_VALUES: &str =
        "A watchlist holds at most 5,000 values. Follow a threat intel feed for a longer list.";
    /// A list past its patterns (`tooManyPatterns`).
    pub const TOO_MANY_PATTERNS: &str = "A watchlist holds at most 100 values with *.";
    /// A list past its ranges (`tooManyRanges`).
    pub const TOO_MANY_RANGES: &str = "A watchlist holds at most 100 address ranges.";
    /// One update writing one value to several rows.
    pub const ONE_VALUE_AT_A_TIME: &str =
        "A watchlist holds each value once: change one value at a time.";
}

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// A length as JavaScript counts it.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `normalizeSecurityWatchlistValue` of text: trimmed, with no run of wildcards.
pub(crate) fn normalize_value_text(text: &str) -> String {
    normalize_text(text)
}

/// `normalizeSecurityWatchlistValue` of text: trimmed, with no run of wildcards.
fn normalize_text(text: &str) -> String {
    let mut text = js_trim(text).to_string();
    while text.contains("**") {
        text = text.replace("**", "*");
    }
    text
}

/// `normalizeSecurityWatchlistValue`: a value as stored; anything but text is no value.
pub fn normalize_value(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(normalize_text)
        .unwrap_or_default()
}

/// `getSecurityWatchlistValueKey`: what two spellings of one value share in a list - its case.
pub fn value_key(value: &str) -> String {
    normalize_text(value).to_lowercase()
}

/// `normalizeSecurityWatchlistNote` of text: a note as stored, trimmed.
pub(crate) fn normalize_note_text(text: &str) -> String {
    js_trim(text).to_string()
}

/// `normalizeSecurityWatchlistNote`: a note as stored, trimmed; anything but text is none.
pub(crate) fn normalize_note(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|note| js_trim(note).to_string())
        .unwrap_or_default()
}

/// How a value matches events (`SecurityWatchlistValueMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueMatch {
    /// As written.
    Exact,
    /// As a pattern with `*`.
    Pattern,
    /// As an address range.
    Range,
}

/// `getSecurityWatchlistValueMatch`: an address range in an IP address list, a pattern when it
/// holds a `*`, or as written.
pub fn value_match(value: &str, entity_type: Option<&str>) -> ValueMatch {
    let value = normalize_text(value);
    if entity_type == Some(IP_ADDRESS) && is_exception_cidr(&value) {
        ValueMatch::Range
    } else if value.contains(WILDCARD) {
        ValueMatch::Pattern
    } else {
        ValueMatch::Exact
    }
}

/// Whether the text holds a character no value carries: a tab, a line break, any control
/// character (`hasControlCharacter`).
fn has_control_character(text: &str) -> bool {
    text.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
}

/// The hex digest of MD5, SHA-1, SHA-256 or SHA-512 (`FILE_HASH_REGEX`).
fn is_file_hash(value: &str) -> bool {
    matches!(value.len(), 32 | 40 | 64 | 128) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `getSecurityWatchlistValueProblem`: what is wrong with one value for a list of this kind -
/// missing, a lone `*` (which would match everything), too long, not one line, or not what the
/// list holds: an IP address list holds addresses, ranges and patterns, a file hash list hex
/// digests.
pub fn value_problem(value: Option<&Value>, entity_type: Option<&str>) -> Option<&'static str> {
    let value = normalize_value(value);
    if value.is_empty() {
        return Some(messages::ENTER_VALUE);
    }
    if value == "*" {
        return Some(messages::LONE_WILDCARD);
    }
    if js_length(&value) > VALUE_MAX_LENGTH {
        return Some(messages::VALUE_TOO_LONG);
    }
    if has_control_character(&value) {
        return Some(messages::VALUE_NOT_ONE_LINE);
    }
    if entity_type == Some(IP_ADDRESS)
        && !is_ip_address(&value)
        && !is_exception_cidr(&value)
        && !value.contains(WILDCARD)
    {
        return Some(messages::NOT_AN_ADDRESS);
    }
    if entity_type == Some(FILE_HASH) && !is_file_hash(&value) {
        return Some(messages::NOT_A_HASH);
    }
    None
}

/// `getSecurityWatchlistNoteProblem`.
pub fn note_problem(note: Option<&Value>) -> Option<&'static str> {
    (js_length(&normalize_note(note)) > NOTE_MAX_LENGTH).then_some(messages::NOTE_TOO_LONG)
}

/// `getSecurityWatchlistExpiryProblem`: the moment a value leaves its list is none, or a date
/// still to come. Node's date columns hold a `Date` by the time a hook reads them - text of an
/// ISO shape, or a date on the wire (`coerceDateColumnValue`) - and other text as it was written,
/// read as JavaScript reads a date; a number, or anything else, is no date.
pub fn expiry_problem(value: Option<&Value>, now: DateTime<Utc>) -> Option<&'static str> {
    let expires_at = match value {
        None | Some(Value::Null) => return None,
        Some(Value::String(text)) if text.is_empty() => return None,
        Some(value @ (Value::String(_) | Value::Object(_))) => date_of(value),
        Some(_) => None,
    };
    match expires_at {
        None => Some(messages::EXPIRY_NOT_A_DATE),
        Some(at) if at <= now => Some(messages::EXPIRY_PASSED),
        Some(_) => None,
    }
}

/// How many values of each match a list holds (`SecurityWatchlistValueCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ValueCounts {
    /// Every value.
    pub total: usize,
    /// Values with `*`.
    pub patterns: usize,
    /// Address ranges.
    pub ranges: usize,
}

/// `countSecurityWatchlistValues`.
pub fn count_values<'a>(
    values: impl IntoIterator<Item = &'a str>,
    entity_type: Option<&str>,
) -> ValueCounts {
    let mut counts = ValueCounts::default();
    for value in values {
        counts.total += 1;
        match value_match(value, entity_type) {
            ValueMatch::Pattern => counts.patterns += 1,
            ValueMatch::Range => counts.ranges += 1,
            ValueMatch::Exact => {}
        }
    }
    counts
}

/// `getSecurityWatchlistSizeProblem`: a list past the most values, patterns or ranges it keeps.
pub fn size_problem(counts: ValueCounts) -> Option<&'static str> {
    if counts.total > VALUES_MAX {
        return Some(messages::TOO_MANY_VALUES);
    }
    if counts.patterns > PATTERN_VALUES_MAX {
        return Some(messages::TOO_MANY_PATTERNS);
    }
    if counts.ranges > RANGE_VALUES_MAX {
        return Some(messages::TOO_MANY_RANGES);
    }
    None
}

/// `getWrittenWatchlistId`: the list a write names, under its id column or the relation a form
/// sends; `None` when it names none, or clears it.
fn written_watchlist_id(data: &PgRow) -> Option<String> {
    data.get(WATCHLIST_KEYS[0])
        .or_else(|| data.get(WATCHLIST_KEYS[1]))
        .and_then(relation_id::read)
}

/// What an update leaves in `column` of `row`: what it writes there - a clear included - or what
/// the row holds.
fn written_or_stored<'a>(data: &'a PgRow, row: &'a PgRow, column: &str) -> Option<&'a Value> {
    data.get(column).or_else(|| row.get(column))
}

/// A watchlist, as its values are checked against it.
struct Watchlist {
    name: String,
    entity_type: Option<String>,
    source: Option<String>,
}

impl Watchlist {
    /// The list's name in a refusal (`name || "This watchlist"`).
    fn named(&self) -> &str {
        if self.name.is_empty() {
            "This watchlist"
        } else {
            &self.name
        }
    }

    /// `assertKeptByHand`: a list that follows a feed takes no value of anyone's, and a list read
    /// from an address none by hand.
    fn assert_kept_by_hand(&self) -> Result<(), DbError> {
        match self.source.as_deref() {
            Some(SOURCE_FEED) => Err(bad_data(messages::KEPT_BY_FEED)),
            Some(SOURCE_URL) => Err(bad_data(messages::KEPT_BY_URL)),
            _ => Ok(()),
        }
    }

    /// `assertValueFits`: the value is one the list holds, and its note fits.
    fn assert_value_fits(
        &self,
        value: Option<&Value>,
        note: Option<&Value>,
    ) -> Result<(), DbError> {
        match value_problem(value, self.entity_type.as_deref()).or_else(|| note_problem(note)) {
            Some(problem) => Err(bad_data(problem)),
            None => Ok(()),
        }
    }

    /// `assertListTakes`: the list holds no other row of the value (whatever the case), and the
    /// list as it would then be keeps within its limits. `row` is the value's own row, for an
    /// update.
    fn assert_list_takes(
        &self,
        existing: &[PgRow],
        row: Option<&str>,
        value: &str,
    ) -> Result<(), DbError> {
        let is_row = |id: Option<&String>| {
            row.zip(id)
                .is_some_and(|(row, id)| row.eq_ignore_ascii_case(id))
        };
        let mut by_key: HashMap<String, Option<String>> = HashMap::new();
        for item in existing {
            by_key.insert(
                value_key(text_of(item, "value").unwrap_or_default()),
                id_of(item, "_id"),
            );
        }
        if by_key
            .get(&value_key(value))
            .is_some_and(|holder| !is_row(holder.as_ref()))
        {
            return Err(bad_data(format!("{} already holds {value}.", self.named())));
        }
        let kept = existing
            .iter()
            .filter(|item| !is_row(id_of(item, "_id").as_ref()))
            .map(|item| text_of(item, "value").unwrap_or_default());
        let counts = count_values(
            kept.chain(std::iter::once(value)),
            self.entity_type.as_deref(),
        );
        match size_problem(counts) {
            Some(problem) => Err(bad_data(problem)),
            None => Ok(()),
        }
    }
}

/// `readWatchlist`: the list a value goes on, read as OneUptime; a list that is not there is
/// refused as no list.
async fn read_watchlist(ctx: &HookContext<'_>, id: &str) -> Result<Watchlist, DbError> {
    let row = match Uuid::parse_str(js_trim(id)) {
        Ok(id) => {
            ctx.service
                .find_one_by_id(
                    table("SecurityWatchlist")?,
                    id,
                    Some(&select(&[
                        "_id",
                        "projectId",
                        "name",
                        "entityType",
                        "source",
                    ])),
                    &InteractionProps::root(),
                )
                .await?
        }
        Err(_) => None,
    };
    let row = row.ok_or_else(|| bad_data(messages::CHOOSE_WATCHLIST))?;
    Ok(Watchlist {
        name: text_of(&row, "name").unwrap_or_default().to_string(),
        entity_type: text_of(&row, "entityType").map(str::to_string),
        source: text_of(&row, "source").map(str::to_string),
    })
}

/// `readListValues`: the values a list holds, with their ids, oldest first, read as OneUptime.
async fn read_list_values(ctx: &HookContext<'_>, list_id: &str) -> Result<Vec<PgRow>, DbError> {
    let by_id = Map::from_iter([("_id".to_string(), json!("ASC"))]);
    let mut values: Vec<PgRow> = Vec::new();
    loop {
        let page = ctx
            .service
            .find_by(
                ctx.table,
                Map::from_iter([("securityWatchlistId".to_string(), json!(list_id))]),
                Some(&select(&["_id", "value", "note", "expiresAt"])),
                Some(&by_id),
                values.len() as u64,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        let read = page.len();
        values.extend(page);
        if read < LIMIT_MAX as usize {
            return Ok(values);
        }
    }
}

/// `recountWatchlist`: a list's count (`SecurityWatchlist.valueCount`) as it stands - read again
/// after every write rather than added to, so a write that failed half way, or two at once, leave
/// it right. What the list holds now.
pub async fn recount_watchlist(service: &PgService, list_id: Uuid) -> Result<u64, DbError> {
    let root = InteractionProps::root();
    let counted = service
        .count_by(
            table("SecurityWatchlistItem")?,
            Map::from_iter([(
                "securityWatchlistId".to_string(),
                json!(list_id.to_string()),
            )]),
            None,
            &root,
            false,
        )
        .await?
        .count;
    service
        .update_one_by_id(
            table("SecurityWatchlist")?,
            list_id,
            Map::from_iter([("valueCount".to_string(), json!(counted))]),
            None,
            &root,
        )
        .await?;
    Ok(counted)
}

/// `recountWatchlists`: each list's count after a write that touched them; a failure is logged,
/// never the write's.
async fn recount_watchlists(service: &PgService, list_ids: Vec<String>) {
    let mut seen = BTreeSet::new();
    for list_id in list_ids {
        if !seen.insert(list_id.clone()) {
            continue;
        }
        let counted = match Uuid::parse_str(&list_id) {
            Ok(id) => recount_watchlist(service, id).await.map(|_| ()),
            Err(error) => Err(bad_data(error.to_string())),
        };
        if let Err(error) = counted {
            tracing::error!(
                error = %error,
                "SecurityWatchlistItemService: could not count the values of watchlist {list_id}:"
            );
        }
    }
}

/// The lists whose values a delete removes, for their counts after it.
struct ListsOfDelete(Vec<String>);

/// Model hooks for `SecurityWatchlistItem` (`SecurityWatchlistItemService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SecurityWatchlistItemHooks;

#[async_trait]
impl ModelHooks for SecurityWatchlistItemHooks {
    /// A new value: on a list kept by hand, one the list holds, its note and moment to leave
    /// fitting, and not on the list yet, whose limits it keeps. The list stored under its id
    /// column, however the write named it.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let list_id = written_watchlist_id(&create_by.data)
            .ok_or_else(|| bad_data(messages::CHOOSE_WATCHLIST))?;
        let list = read_watchlist(&ctx, &list_id).await?;
        list.assert_kept_by_hand()?;
        let data = &mut create_by.data;
        let value = normalize_value(data.get("value"));
        data.insert("value".to_string(), Value::String(value.clone()));
        if data.get("note").is_some_and(|note| !note.is_null()) {
            let note = normalize_note(data.get("note"));
            data.insert("note".to_string(), Value::String(note));
        }
        list.assert_value_fits(data.get("value"), data.get("note"))?;
        if let Some(problem) = expiry_problem(data.get("expiresAt"), now()) {
            return Err(bad_data(problem));
        }
        relation_id::stamp(data, &WATCHLIST_KEYS, Some(&list_id));
        let existing = read_list_values(&ctx, &list_id).await?;
        list.assert_list_takes(&existing, None, &value)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(list_id) = id_of(&created, "securityWatchlistId") {
            recount_watchlists(ctx.service, vec![list_id]).await;
        }
        Ok(created)
    }

    /// A value changed is checked as a new one is, against its own list and the list's other
    /// values; a value never moves to another list. A person changes no value of a list a feed
    /// or an address keeps; OneUptime's reads of an address do.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if data.contains_key("value") {
            let value = normalize_value(data.get("value"));
            data.insert("value".to_string(), Value::String(value));
        }
        if let Some(Value::String(note)) = data.get("note") {
            let note = js_trim(note).to_string();
            data.insert("note".to_string(), Value::String(note));
        }
        // A new moment to leave the list is one still to come; none keeps the value until
        // someone removes it.
        if data.contains_key("expiresAt") {
            if let Some(problem) = expiry_problem(data.get("expiresAt"), now()) {
                return Err(bad_data(problem));
            }
        }
        if !["value", "note", "expiresAt"]
            .iter()
            .any(|column| data.contains_key(*column))
        {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "securityWatchlistId", "value", "note"]),
            )
            .await?;
        let writes_value = update_by.data.contains_key("value");
        if writes_value && rows.len() > 1 {
            return Err(bad_data(messages::ONE_VALUE_AT_A_TIME));
        }
        for row in &rows {
            let Some(list_id) = id_of(row, "securityWatchlistId") else {
                continue;
            };
            let list = read_watchlist(&ctx, &list_id).await?;
            if !update_by.props.is_root {
                list.assert_kept_by_hand()?;
            }
            list.assert_value_fits(
                written_or_stored(&update_by.data, row, "value"),
                written_or_stored(&update_by.data, row, "note"),
            )?;
            if writes_value {
                let existing = read_list_values(&ctx, &list_id).await?;
                let value = normalize_value(update_by.data.get("value"));
                list.assert_list_takes(&existing, id_of(row, "_id").as_deref(), &value)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// The lists whose values a delete removes, for their counts after it. A person deletes no
    /// value of a list read from an address - the next read would bring it back; OneUptime's own
    /// deletes (a read's replace, a value whose moment to leave has come) are the list's.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "securityWatchlistId"]),
            )
            .await?;
        let list_ids: Vec<String> = rows
            .iter()
            .filter_map(|row| id_of(row, "securityWatchlistId"))
            .collect();
        if !delete_by.props.is_root && !list_ids.is_empty() {
            let unique: BTreeSet<&String> = list_ids.iter().collect();
            let lists = ctx
                .service
                .find_by(
                    table("SecurityWatchlist")?,
                    Map::from_iter([(
                        "_id".to_string(),
                        json!({ "_type": "Includes", "value": unique }),
                    )]),
                    Some(&select(&["_id", "source"])),
                    None,
                    0,
                    LIMIT_MAX,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            if lists
                .rows
                .iter()
                .any(|list| text_of(list, "source") == Some(SOURCE_URL))
            {
                return Err(bad_data(messages::KEPT_BY_URL));
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ListsOfDelete(list_ids)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(ListsOfDelete(list_ids)) = on_delete.carry_forward.take::<ListsOfDelete>() {
            recount_watchlists(ctx.service, list_ids).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::date_text;
    use super::*;
    use chrono::Duration;

    fn problem(value: &str, entity_type: &str) -> Option<&'static str> {
        value_problem(Some(&json!(value)), Some(entity_type))
    }

    #[test]
    fn a_value_is_kept_trimmed_with_one_wildcard_a_run_and_told_apart_whatever_its_case() {
        assert_eq!(
            normalize_value(Some(&json!("  svc-***-prod  "))),
            "svc-*-prod"
        );
        assert_eq!(normalize_value(Some(&json!(5))), "");
        assert_eq!(normalize_value(None), "");
        assert_eq!(value_key(" Alice@Example.com "), "alice@example.com");
        assert_eq!(normalize_note(Some(&json!("  why  "))), "why");
        assert_eq!(normalize_note(Some(&json!(7))), "");
    }

    #[test]
    fn a_value_is_one_its_list_holds_in_the_form_s_words() {
        assert_eq!(problem("   ", "User"), Some(messages::ENTER_VALUE));
        assert_eq!(
            value_problem(Some(&json!(42)), Some("User")),
            Some(messages::ENTER_VALUE)
        );
        assert_eq!(problem(" ** ", "User"), Some(messages::LONE_WILDCARD));
        assert_eq!(
            problem(&"a".repeat(257), "User"),
            Some(messages::VALUE_TOO_LONG)
        );
        assert_eq!(problem(&"a".repeat(256), "User"), None);
        assert_eq!(problem("a\tb", "User"), Some(messages::VALUE_NOT_ONE_LINE));
        assert_eq!(
            problem("a\u{7f}b", "Host"),
            Some(messages::VALUE_NOT_ONE_LINE)
        );
        for address in [
            "10.0.0.1",
            "10.20.0.0/16",
            "10.20.*",
            "2001:db8::1",
            "::1/128",
        ] {
            assert_eq!(problem(address, "IP Address"), None, "{address}");
        }
        for not_one in ["10.0.0.256", "10.0.0.0/33", "server-1", "10.0.0.0/16/2"] {
            assert_eq!(
                problem(not_one, "IP Address"),
                Some(messages::NOT_AN_ADDRESS),
                "{not_one}"
            );
        }
        assert_eq!(problem(&"A".repeat(32), "File Hash"), None);
        assert_eq!(problem(&"f".repeat(128), "File Hash"), None);
        assert_eq!(
            problem(&"f".repeat(33), "File Hash"),
            Some(messages::NOT_A_HASH)
        );
        assert_eq!(problem("abc*", "File Hash"), Some(messages::NOT_A_HASH));
        assert_eq!(problem("anything goes", "Other"), None);
        assert_eq!(
            note_problem(Some(&json!(format!(" {} ", "n".repeat(500))))),
            None
        );
        assert_eq!(
            note_problem(Some(&json!("n".repeat(501)))),
            Some(messages::NOTE_TOO_LONG)
        );
        assert_eq!(note_problem(Some(&Value::Null)), None);
    }

    #[test]
    fn a_value_leaves_its_list_at_a_moment_still_to_come_or_never() {
        let now = now();
        let at = |offset: Duration| json!(date_text(now + offset));
        assert_eq!(expiry_problem(None, now), None);
        assert_eq!(expiry_problem(Some(&Value::Null), now), None);
        assert_eq!(expiry_problem(Some(&json!("")), now), None);
        assert_eq!(expiry_problem(Some(&at(Duration::days(1))), now), None);
        assert_eq!(
            expiry_problem(
                Some(&json!({ "_type": "DateTime", "value": "2999-01-01T00:00:00Z" })),
                now
            ),
            None
        );
        assert_eq!(
            expiry_problem(Some(&at(Duration::zero())), now),
            Some(messages::EXPIRY_PASSED)
        );
        assert_eq!(
            expiry_problem(Some(&json!("2020-01-01")), now),
            Some(messages::EXPIRY_PASSED)
        );
        for not_a_date in [
            json!("soon"),
            json!("  "),
            json!(4_102_444_800_000_i64),
            json!(true),
        ] {
            assert_eq!(
                expiry_problem(Some(&not_a_date), now),
                Some(messages::EXPIRY_NOT_A_DATE),
                "{not_a_date}"
            );
        }
    }

    #[test]
    fn a_list_keeps_within_its_values_patterns_and_ranges() {
        let ranges = count_values(["10.0.0.0/8", "10.*", "10.0.0.1"], Some("IP Address"));
        assert_eq!(
            ranges,
            ValueCounts {
                total: 3,
                patterns: 1,
                ranges: 1
            }
        );
        // A range is a range only on an address list.
        assert_eq!(
            count_values(["10.0.0.0/8"], Some("Other")),
            ValueCounts {
                total: 1,
                patterns: 0,
                ranges: 0
            }
        );
        let at = |total, patterns, ranges| {
            size_problem(ValueCounts {
                total,
                patterns,
                ranges,
            })
        };
        assert_eq!(at(VALUES_MAX, PATTERN_VALUES_MAX, RANGE_VALUES_MAX), None);
        assert_eq!(at(VALUES_MAX + 1, 0, 0), Some(messages::TOO_MANY_VALUES));
        assert_eq!(
            at(10, PATTERN_VALUES_MAX + 1, 0),
            Some(messages::TOO_MANY_PATTERNS)
        );
        assert_eq!(
            at(10, 0, RANGE_VALUES_MAX + 1),
            Some(messages::TOO_MANY_RANGES)
        );
    }

    #[test]
    fn a_list_takes_a_value_it_does_not_hold_and_a_row_keeps_its_own() -> Result<(), DbError> {
        let list = Watchlist {
            name: "vip_users".to_string(),
            entity_type: Some("User".to_string()),
            source: None,
        };
        let row = |id: &str, value: &str| {
            Map::from_iter([
                ("_id".to_string(), json!(id)),
                ("value".to_string(), json!(value)),
            ])
        };
        let existing = vec![row("A1", "Alice"), row("b2", "bob")];
        assert!(matches!(
            list.assert_list_takes(&existing, None, "ALICE"),
            Err(DbError::BadData(message)) if message == "vip_users already holds ALICE."
        ));
        list.assert_list_takes(&existing, None, "carol")?;
        // A row written again, in another case, is its own.
        list.assert_list_takes(&existing, Some("a1"), "alice")?;
        assert!(matches!(
            list.assert_list_takes(&existing, Some("b2"), "Alice"),
            Err(DbError::BadData(message)) if message == "vip_users already holds Alice."
        ));
        let unnamed = Watchlist {
            name: String::new(),
            ..list
        };
        assert!(matches!(
            unnamed.assert_list_takes(&existing, None, "bob"),
            Err(DbError::BadData(message)) if message == "This watchlist already holds bob."
        ));
        let full: Vec<PgRow> = (0..PATTERN_VALUES_MAX)
            .map(|n| row(&format!("p{n}"), &format!("svc-{n}-*")))
            .collect();
        assert!(matches!(
            unnamed.assert_list_takes(&full, None, "*-admin"),
            Err(DbError::BadData(message)) if message == messages::TOO_MANY_PATTERNS
        ));
        // A pattern changed into another takes no room of its own.
        unnamed.assert_list_takes(&full, Some("p0"), "svc-0-admin-*")?;
        Ok(())
    }

    #[test]
    fn a_list_a_feed_or_an_address_keeps_takes_no_value_by_hand() {
        let list = |source: Option<&str>| Watchlist {
            name: "l".to_string(),
            entity_type: None,
            source: source.map(str::to_string),
        };
        assert!(list(None).assert_kept_by_hand().is_ok());
        assert!(list(Some("Values")).assert_kept_by_hand().is_ok());
        assert!(matches!(
            list(Some("Threat Intel Feed")).assert_kept_by_hand(),
            Err(DbError::BadData(message)) if message == messages::KEPT_BY_FEED
        ));
        assert!(matches!(
            list(Some("URL")).assert_kept_by_hand(),
            Err(DbError::BadData(message)) if message == messages::KEPT_BY_URL
        ));
    }
}
