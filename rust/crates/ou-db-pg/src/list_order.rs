//! The arithmetic of a list people put in order by dragging its rows, ported from Node's
//! `Common/Utils/ListOrder.ts`: what a row's number is, the order a list is shown in, the
//! number that puts a new row last, and the rows that step aside for a row put at a number
//! another row holds.
//!
//! 1 is the top of a list; a list that counts down (`SortOrder::Descending`) has its highest
//! number on top. A row without a number comes after every row that has one, and two rows at
//! one number are read the older first, then by id.

use crate::metadata::list_order_spec;
use crate::query::SortDirection;
use chrono::DateTime;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;

/// Which way a list counts: Node's `SortOrder`, as `ListOrder.ts` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    /// 1 is the top (`SortOrder.Ascending`).
    Ascending,
    /// The highest number is the top (`SortOrder.Descending`).
    Descending,
}

impl SortOrder {
    /// The way a list counts whose highest number is its top when `descending`, as a list's
    /// `@ListOrderColumn` says (`ListOrderSpec::descending`).
    pub const fn from_descending(descending: bool) -> Self {
        if descending {
            Self::Descending
        } else {
            Self::Ascending
        }
    }
}

/// A row of a list, as the arithmetic reads it: Node's `ListOrderItem`, with its number
/// already read (`to_list_order_number`) and its age too (`to_time`).
#[derive(Debug, Clone, PartialEq)]
pub struct ListOrderItem {
    /// The row's id.
    pub id: String,
    /// Its number, when it has one.
    pub value: Option<f64>,
    /// When it was created, in milliseconds, when that can be read: breaks ties.
    pub created_at: Option<i64>,
}

/// A row given another number: Node's `ListOrderChange`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListOrderChange {
    /// The row's id.
    pub id: String,
    /// Its new number.
    pub value: f64,
}

/// JavaScript's `trim()`: its white space and line terminators, which are Unicode's white
/// space without U+0085, and U+FEFF.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// JavaScript's `Number(text)`, of text that is not blank: a decimal, or a `0x` / `0o` / `0b`
/// integer, around white space; `None` for anything else (`NaN`).
fn number_of_text(text: &str) -> Option<f64> {
    let text = js_trim(text);
    let radix = match text.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => return text.parse().ok(),
    };
    let digits = text.get(2..).filter(|digits| !digits.is_empty())?;
    digits.chars().try_fold(0.0, |total: f64, c| {
        c.to_digit(radix)
            .map(|digit| total * f64::from(radix) + f64::from(digit))
    })
}

/// Node's `toListOrderNumber`: a stored or sent number, or text that reads as one; `None`
/// for anything else, an infinite or a NaN.
pub fn to_list_order_number(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !js_trim(text).is_empty() => number_of_text(text),
        _ => None,
    };
    number.filter(|number| number.is_finite())
}

/// Node's `toTime`: when a row was created, in milliseconds (`new Date(value).getTime()`), as
/// a row read from the database holds it; `None` when it can't be read.
pub fn to_time(value: Option<&Value>) -> Option<i64> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// Node's `toRank`: closeness to the top, smaller is nearer, whichever way the list counts.
fn to_rank(value: f64, sort_order: SortOrder) -> f64 {
    match sort_order {
        SortOrder::Ascending => value,
        SortOrder::Descending => 0.0 - value,
    }
}

/// Node's `fromRank`: the number of a rank.
fn from_rank(rank: f64, sort_order: SortOrder) -> f64 {
    to_rank(rank, sort_order)
}

/// A rank as `getListOrderCollisionChanges` keys its `Map` by one: -0 is 0 there.
fn rank_key(rank: f64) -> u64 {
    (rank + 0.0).to_bits()
}

/// Node's `compareListOrderValues`: the top first, a row without a number last; two rows at
/// one number, or two without one, tie.
pub fn compare_values(a: Option<f64>, b: Option<f64>, sort_order: SortOrder) -> Ordering {
    match (a, b) {
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(a), Some(b)) if a != b => {
            if to_rank(a, sort_order) < to_rank(b, sort_order) {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        _ => Ordering::Equal,
    }
}

/// Node's `compareListOrderItems`: by number, then the older row first (a row whose age can't
/// be read after one whose can), then by id.
pub fn compare_items(a: &ListOrderItem, b: &ListOrderItem, sort_order: SortOrder) -> Ordering {
    compare_values(a.value, b.value, sort_order)
        .then_with(|| match (a.created_at, b.created_at) {
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (a, b) => a.cmp(&b),
        })
        .then_with(|| a.id.cmp(&b.id))
}

/// Node's `sortListOrderItems`: a copy of the rows, the top first.
pub fn sort_items(items: &[ListOrderItem], sort_order: SortOrder) -> Vec<ListOrderItem> {
    let mut sorted = items.to_vec();
    sorted.sort_by(|a, b| compare_items(a, b, sort_order));
    sorted
}

/// What a query's `ORDER BY` says to read the rows of `table` as its list shows them, its top
/// first: by number, of two at one number the older first, then by ID, as [`compare_items`] has
/// them. The five numbered lists go from the number to the ID, as each of them says. The rows of a
/// table that is no such list come the newest first, as a read that asks for no order gives them.
pub fn in_list_order(table: &str) -> String {
    order_by(table, false)
}

/// [`in_list_order`] from the end of the list up, the last row it shows first: how the least
/// severe of a project's severities is read.
pub fn from_end_of_list(table: &str) -> String {
    order_by(table, true)
}

fn order_by(table: &str, from_end: bool) -> String {
    let (first, ties) = match list_order_spec(table) {
        Some(spec) => ((spec.column, SortDirection::of_list(spec)), spec.ties()),
        None => (("createdAt", SortDirection::Desc), &["_id"][..]),
    };
    let ties = ties.iter().map(|column| (*column, SortDirection::Asc));
    let columns: Vec<String> = std::iter::once(first)
        .chain(ties)
        .map(|(column, direction)| {
            let direction = if from_end {
                direction.reversed()
            } else {
                direction
            };
            format!("\"{column}\" {}", direction.as_sql())
        })
        .collect();
    columns.join(", ")
}

/// Node's `needsListOrderNormalization`: whether any row lacks a number or two
/// rows share the same number (lists with unique numbers and gaps are left alone).
pub fn needs_normalization(items: &[ListOrderItem]) -> bool {
    let mut seen = std::collections::HashSet::with_capacity(items.len());
    for item in items {
        let Some(value) = item.value else {
            return true;
        };
        if !seen.insert(rank_key(value)) {
            return true;
        }
    }
    false
}

/// Node's `getListOrderChanges`: assigns `1..=n` (Ascending) or `n..=1`
/// (Descending) to `ordered_items` and returns only the rows whose number changed.
pub fn list_order_changes(
    ordered_items: &[ListOrderItem],
    sort_order: SortOrder,
) -> Vec<ListOrderChange> {
    let count = ordered_items.len();
    let mut changes = Vec::new();
    for (index, item) in ordered_items.iter().enumerate() {
        let target = match sort_order {
            SortOrder::Ascending => (index + 1) as f64,
            SortOrder::Descending => (count - index) as f64,
        };
        if item
            .value
            .is_none_or(|cur| rank_key(cur) != rank_key(target))
        {
            changes.push(ListOrderChange {
                id: item.id.clone(),
                value: target,
            });
        }
    }
    changes
}

/// Largest and smallest whole numbers stored in 32-bit PostgreSQL list-order columns (`int4`).
pub const MAX_LIST_ORDER_VALUE: f64 = i32::MAX as f64;
pub const MIN_LIST_ORDER_VALUE: f64 = i32::MIN as f64;

/// Node's `getListOrderAppendValue`: the number that puts a new row last - one past the last
/// row's whole number, or 1 in a list with no numbered row. Clamped to 32-bit `integer` bounds so
/// a list whose last entry already holds `2,147,483,647` still accepts new entries (tie-broken by
/// `createdAt`, `_id`) instead of overflowing PostgreSQL `int4`.
pub fn append_value(siblings: &[ListOrderItem], sort_order: SortOrder) -> f64 {
    let last = siblings
        .iter()
        .filter_map(|sibling| sibling.value)
        .map(|value| to_rank(value, sort_order))
        .fold(None, |last: Option<f64>, rank| {
            Some(last.map_or(rank, |last| last.max(rank)))
        });
    match last {
        None => 1.0,
        Some(rank) => from_rank(rank.floor() + 1.0, sort_order)
            .clamp(MIN_LIST_ORDER_VALUE, MAX_LIST_ORDER_VALUE),
    }
}

/// Node's `getListOrderCollisionChanges`: the rows that step aside for row `item_id` to be put
/// at `requested` rather than beside the row holding it - one step away each, down the list
/// for a row moving up (or new), up it for one moving down, until a step lands on a free
/// number. The row's own old number, `previous`, is free.
pub fn collision_changes(
    siblings: &[ListOrderItem],
    item_id: &str,
    previous: Option<f64>,
    requested: Option<f64>,
    sort_order: SortOrder,
) -> Vec<ListOrderChange> {
    let Some(requested) = requested else {
        return Vec::new();
    };
    let requested_rank = to_rank(requested, sort_order);
    let previous_rank = previous.map(|previous| to_rank(previous, sort_order));
    if previous_rank == Some(requested_rank) {
        return Vec::new();
    }
    let mut rows_by_rank: HashMap<u64, Vec<&ListOrderItem>> = HashMap::new();
    let numbered = siblings
        .iter()
        .filter(|sibling| sibling.id != item_id)
        .filter_map(|sibling| Some((rank_key(to_rank(sibling.value?, sort_order)), sibling)));
    for (key, sibling) in numbered {
        rows_by_rank.entry(key).or_default().push(sibling);
    }
    let step = match previous_rank {
        Some(previous_rank) if requested_rank > previous_rank => -1.0,
        _ => 1.0,
    };
    let mut changes = Vec::new();
    let mut rank = requested_rank;
    while let Some(moving) = rows_by_rank.get(&rank_key(rank)) {
        let next_rank = rank + step;
        let next_value = from_rank(next_rank, sort_order);
        if !(MIN_LIST_ORDER_VALUE..=MAX_LIST_ORDER_VALUE).contains(&next_value) {
            break;
        }
        changes.extend(moving.iter().map(|row| ListOrderChange {
            id: row.id.clone(),
            value: next_value,
        }));
        rank = next_rank;
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn item(id: &str, value: Option<f64>, created_at: Option<i64>) -> ListOrderItem {
        ListOrderItem {
            id: id.to_string(),
            value,
            created_at,
        }
    }

    fn change(id: &str, value: f64) -> ListOrderChange {
        ListOrderChange {
            id: id.to_string(),
            value,
        }
    }

    #[test]
    fn a_number_is_read_as_node_reads_one() -> TestResult {
        let read = |value: Value| to_list_order_number(Some(&value));
        assert_eq!(read(json!(3)), Some(3.0));
        assert_eq!(read(json!(2.5)), Some(2.5));
        assert_eq!(read(json!(" 4 ")), Some(4.0));
        assert_eq!(read(json!("\u{feff}7\u{a0}")), Some(7.0));
        assert_eq!(read(json!("+.5")), Some(0.5));
        assert_eq!(read(json!("5.")), Some(5.0));
        assert_eq!(read(json!("1e3")), Some(1000.0));
        assert_eq!(read(json!("0x1F")), Some(31.0));
        assert_eq!(read(json!("0O17")), Some(15.0));
        assert_eq!(read(json!(" 0b101 ")), Some(5.0));
        for unset in [
            json!(" "),
            json!("x"),
            json!("Infinity"),
            json!("-Infinity"),
            json!("1e999"),
            json!("nan"),
            json!("1_000"),
            json!("\u{85}7"),
            json!("0x"),
            json!("0xg"),
            json!("-0x10"),
            json!(null),
            json!(true),
            json!([1]),
            json!({"value": 1}),
        ] {
            assert_eq!(read(unset.clone()), None, "{unset}");
        }
        assert_eq!(to_list_order_number(None), None);
        Ok(())
    }

    #[test]
    fn a_row_s_age_is_read_from_its_timestamp() -> TestResult {
        let at = |value: Value| to_time(Some(&value));
        assert_eq!(
            at(json!("2026-01-01T00:00:00.250+00:00")),
            Some(1_767_225_600_250)
        );
        assert_eq!(at(json!("2026-01-01T01:00:00Z")), Some(1_767_229_200_000));
        assert_eq!(at(json!("soon")), None);
        assert_eq!(at(json!(5)), None);
        assert_eq!(to_time(None), None);
        Ok(())
    }

    #[test]
    fn a_list_is_shown_top_first_numbered_rows_before_the_rest() -> TestResult {
        let rows = [
            item("d", None, Some(1)),
            item("c", Some(2.0), None),
            item("b", Some(2.0), Some(5)),
            item("a", Some(2.0), Some(5)),
            item("e", Some(1.0), Some(9)),
            item("f", None, None),
        ];
        let ids = |rows: Vec<ListOrderItem>| -> Vec<String> {
            rows.into_iter().map(|row| row.id).collect()
        };
        assert_eq!(
            ids(sort_items(&rows, SortOrder::Ascending)),
            ["e", "a", "b", "c", "d", "f"]
        );
        assert_eq!(
            ids(sort_items(&rows, SortOrder::Descending)),
            ["a", "b", "c", "e", "d", "f"]
        );
        let (dated, undated) = (item("x", None, Some(1)), item("y", None, None));
        assert_eq!(
            compare_items(&dated, &undated, SortOrder::Ascending),
            Ordering::Less
        );
        assert_eq!(
            compare_items(&undated, &dated, SortOrder::Ascending),
            Ordering::Greater
        );
        assert_eq!(
            compare_values(Some(1.0), None, SortOrder::Ascending),
            Ordering::Less
        );
        assert_eq!(
            compare_values(None, Some(1.0), SortOrder::Ascending),
            Ordering::Greater
        );
        assert_eq!(
            compare_values(Some(2.0), Some(1.0), SortOrder::Ascending),
            Ordering::Greater
        );
        assert_eq!(
            compare_values(Some(2.0), Some(1.0), SortOrder::Descending),
            Ordering::Less
        );
        assert_eq!(
            compare_values(Some(2.0), Some(2.0), SortOrder::Ascending),
            Ordering::Equal
        );
        assert_eq!(
            compare_values(None, None, SortOrder::Descending),
            Ordering::Equal
        );
        Ok(())
    }

    #[test]
    fn a_list_counts_down_when_its_column_says_so() -> TestResult {
        assert_eq!(SortOrder::from_descending(true), SortOrder::Descending);
        assert_eq!(SortOrder::from_descending(false), SortOrder::Ascending);
        Ok(())
    }

    #[test]
    fn a_new_row_goes_one_past_the_last_whole_number() -> TestResult {
        let rows = [
            item("a", Some(2.5), None),
            item("b", None, None),
            item("c", Some(1.0), None),
        ];
        assert_eq!(append_value(&rows, SortOrder::Ascending), 3.0);
        assert_eq!(append_value(&rows[1..2], SortOrder::Ascending), 1.0);
        assert_eq!(append_value(&[], SortOrder::Descending), 1.0);
        let counting_down = [item("a", Some(5.0), None), item("b", Some(3.0), None)];
        assert_eq!(append_value(&counting_down, SortOrder::Descending), 2.0);
        Ok(())
    }

    #[test]
    fn the_rows_in_the_way_step_aside_until_a_number_is_free() -> TestResult {
        let rows = [
            item("one", Some(1.0), None),
            item("two", Some(2.0), None),
            item("three", Some(3.0), None),
            item("five", Some(5.0), None),
            item("unset", None, None),
        ];
        // A new row at 2: 2 and 3 step down; 4 is free.
        assert_eq!(
            collision_changes(&rows, "new", None, Some(2.0), SortOrder::Ascending),
            [change("two", 3.0), change("three", 4.0)]
        );
        // A row moving up from 5 to 2 steps the same rows down.
        assert_eq!(
            collision_changes(&rows, "five", Some(5.0), Some(2.0), SortOrder::Ascending),
            [change("two", 3.0), change("three", 4.0)]
        );
        // A row moving down from 1 to 3: 3 and 2 step up into its place.
        assert_eq!(
            collision_changes(&rows, "one", Some(1.0), Some(3.0), SortOrder::Ascending),
            [change("three", 2.0), change("two", 1.0)]
        );
        // Nothing holds 4, the row stays where it is, or no number was asked for.
        assert!(collision_changes(&rows, "new", None, Some(4.0), SortOrder::Ascending).is_empty());
        assert!(
            collision_changes(&rows, "two", Some(2.0), Some(2.0), SortOrder::Ascending).is_empty()
        );
        assert!(collision_changes(&rows, "new", None, None, SortOrder::Ascending).is_empty());
        // Counting down, a new row at 3 sends 3 down the list, to 2, and so on.
        assert_eq!(
            collision_changes(&rows, "new", None, Some(3.0), SortOrder::Descending),
            [change("three", 2.0), change("two", 1.0), change("one", 0.0)]
        );
        // Two rows sharing a number step aside together; 0 and -0 are one number.
        let shared = [
            item("a", Some(0.0), None),
            item("b", Some(-0.0), None),
            item("c", Some(1.0), None),
        ];
        assert_eq!(
            collision_changes(&shared, "new", None, Some(0.0), SortOrder::Ascending),
            [change("a", 1.0), change("b", 1.0), change("c", 2.0)]
        );
        // Appending or colliding at 32-bit integer limits never overflows past i32::MAX / i32::MIN.
        let at_max = [item("last", Some(MAX_LIST_ORDER_VALUE), None)];
        assert_eq!(
            append_value(&at_max, SortOrder::Ascending),
            MAX_LIST_ORDER_VALUE
        );
        assert!(collision_changes(
            &at_max,
            "new",
            None,
            Some(MAX_LIST_ORDER_VALUE),
            SortOrder::Ascending
        )
        .is_empty());
        let at_min = [item("last", Some(MIN_LIST_ORDER_VALUE), None)];
        assert_eq!(
            append_value(&at_min, SortOrder::Descending),
            MIN_LIST_ORDER_VALUE
        );
        assert!(collision_changes(
            &at_min,
            "new",
            None,
            Some(MIN_LIST_ORDER_VALUE),
            SortOrder::Descending
        )
        .is_empty());
        Ok(())
    }
}
