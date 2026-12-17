//! The hooks of a saved funnel or retention table (`RumProductAnalyticsSavedViewService`).
//!
//! A definition is kept only as the read routes take it, so a widget that reads it later never
//! meets a step, a window or a segment the read refuses, and nothing a caller sent besides the
//! definition's own fields is stored. A name is kept trimmed, and is never blank. What a saved
//! view is - a funnel or a retention table - stays as it was saved. An application keeps at
//! most [`MAX_SAVED_VIEWS`] of each kind: its pages read the whole list.

use crate::feed::columns;
use crate::js;
use crate::rum_pages;
use async_trait::async_trait;
use ou_db_pg::relation_id::{self, read_into_id_column};
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// The most saved funnels, and the most saved retention tables, an application keeps
/// (`PRODUCT_ANALYTICS_SAVED_VIEWS_PER_APPLICATION_MAX`).
pub const MAX_SAVED_VIEWS: u64 = 100;
/// The longest name (`PRODUCT_ANALYTICS_SAVED_VIEW_NAME_MAX_LENGTH`).
pub const MAX_NAME_LENGTH: usize = 100;

/// The kinds of saved view (`ProductAnalyticsSavedViewType`).
const FUNNEL: &str = "funnel";
const RETENTION: &str = "retention";

/// How long after a funnel's first step a person has to finish it, in milliseconds: an hour, a
/// day (the default), a week, two weeks, 30 days.
const FUNNEL_WINDOWS_MS: [i64; 5] = [
    3_600_000,
    86_400_000,
    604_800_000,
    1_209_600_000,
    2_592_000_000,
];
const DEFAULT_FUNNEL_WINDOW_MS: i64 = 86_400_000;
const FUNNEL_STEPS: std::ops::RangeInclusive<usize> = 2..=6;
const RETENTION_PERIODS: [&str; 3] = ["day", "week", "month"];
const MAX_SEGMENT_FILTERS: usize = 5;
const MAX_FILTER_KEY_LENGTH: usize = 40;
const MAX_FILTER_VALUE_LENGTH: usize = 200;

/// What a segment filters by; the last two name a property by its key.
const EVENT_FIELDS: [&str; 8] = [
    "deviceType",
    "browser",
    "operatingSystem",
    "country",
    "appVersion",
    "page",
    "property",
    "userProperty",
];
const KEYED_FIELDS: [&str; 2] = ["property", "userProperty"];

/// Why a saved view cannot be kept (`PRODUCT_ANALYTICS_SAVED_VIEW_PROBLEMS`), in the words the
/// read routes use for the same mistakes.
pub mod problems {
    /// The definition is not an object.
    pub const NOT_AN_OBJECT: &str = "A saved definition must be an object.";
    /// Too few or too many steps.
    pub const STEPS: &str = "A funnel has 2 to 6 steps.";
    /// A step that names no event.
    pub const STEP: &str =
        "Each step must be an event: a kind and, for a page or a custom event, its name.";
    /// A window the page does not offer.
    pub const WINDOW: &str =
        "windowMs must be one of 3600000, 86400000, 604800000, 1209600000, 2592000000.";
    /// Too many filters.
    pub const FILTERS: &str = "A segment has at most 5 filters.";
    /// A filter that filters by nothing.
    pub const FILTER: &str =
        "Each filter needs a field, a key for a property or a user property, and a value.";
    /// A start event that names no event.
    pub const START_EVENT: &str =
        "The start event must be an event: a kind and, for a page or a custom event, its name.";
    /// A return event that names no event.
    pub const RETURN_EVENT: &str =
        "The return event must be an event: a kind and, for a page or a custom event, its name.";
    /// A period the page does not offer.
    pub const PERIOD: &str = "period must be one of day, week, month.";
    /// No name.
    pub const NAME: &str = "Give it a name.";
    /// A name too long.
    pub const NAME_TOO_LONG: &str = "A name has at most 100 characters.";
    /// An unknown kind.
    pub const VIEW_TYPE: &str = "viewType must be one of funnel, retention.";
    /// A change of kind.
    pub const VIEW_TYPE_FIXED: &str = "A saved funnel stays a funnel, and a saved retention table a retention table: save a new one instead.";
    /// One definition for both kinds.
    pub const ONE_KIND_AT_A_TIME: &str = "A definition is a funnel's or a retention table's: update saved funnels and saved retention tables apart.";
    /// No definition.
    pub const DEFINITION: &str = "Save what the page shows: its definition is missing.";
    /// The application keeps as many as it may.
    pub const TOO_MANY: &str = "An application keeps at most 100 saved funnels and 100 saved retention tables. Delete one you no longer use first.";
}

fn refuse<T>(problem: &str) -> Result<T, DbError> {
    Err(DbError::BadData(problem.to_string()))
}

/// A name as it is kept: trimmed, there, and short enough (`readName`).
pub fn read_name(name: Option<&Value>) -> Result<String, DbError> {
    let name = js::trim(name.and_then(Value::as_str).unwrap_or_default());
    if name.is_empty() {
        return refuse(problems::NAME);
    }
    if js::length(name) > MAX_NAME_LENGTH {
        return refuse(problems::NAME_TOO_LONG);
    }
    Ok(name.to_string())
}

/// An event as a definition names one: a kind and, but for a session's start, a name
/// (`toProductAnalyticsEventRef`).
fn event_ref(value: Option<&Value>) -> Option<Value> {
    let record = value?.as_object()?;
    let kind = record.get("kind")?.as_str()?;
    let name = || {
        record
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let name = match kind {
        "session" => String::new(),
        "page" => Some(rum_pages::page(name())).filter(|page| !page.is_empty())?,
        "custom" => rum_pages::event_name(name())?,
        _ => return None,
    };
    Some(json!({ "kind": kind, "name": name }))
}

/// A filter of a segment: events whose field equals a value (`toProductAnalyticsSegmentFilter`).
fn segment_filter(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    let field = record
        .get("field")?
        .as_str()
        .filter(|field| EVENT_FIELDS.contains(field))?;
    let key = if KEYED_FIELDS.contains(&field) {
        let key = js::trim(record.get("key")?.as_str()?);
        Some(js::slice(key, MAX_FILTER_KEY_LENGTH)).filter(|key| !key.is_empty())?
    } else {
        ""
    };
    let kept = js::slice(record.get("value")?.as_str()?, MAX_FILTER_VALUE_LENGTH);
    // A page as the events keep one, in its one spelling.
    let value = if field == "page" {
        js::slice(&rum_pages::page(kept), MAX_FILTER_VALUE_LENGTH).to_string()
    } else {
        kept.to_string()
    };
    Some(json!({ "field": field, "key": key, "value": value }))
}

/// A segment's filters; none when it has none.
fn read_filters(value: Option<&Value>) -> Result<Vec<Value>, DbError> {
    let filters = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(filters)) if filters.len() <= MAX_SEGMENT_FILTERS => filters,
        Some(_) => return refuse(problems::FILTERS),
    };
    filters
        .iter()
        .map(|filter| match segment_filter(filter) {
            Some(filter) => Ok(filter),
            None => refuse(problems::FILTER),
        })
        .collect()
}

/// A funnel's definition: two to six steps, a time to finish it (a day when none is named) and
/// a segment (`readProductAnalyticsFunnelDefinition`).
fn read_funnel(value: &Map<String, Value>) -> Result<Value, DbError> {
    let steps = match value.get("steps") {
        Some(Value::Array(steps)) if FUNNEL_STEPS.contains(&steps.len()) => steps,
        _ => return refuse(problems::STEPS),
    };
    let steps = steps
        .iter()
        .map(|step| match event_ref(Some(step)) {
            Some(step) => Ok(step),
            None => refuse(problems::STEP),
        })
        .collect::<Result<Vec<Value>, DbError>>()?;
    let window = match value.get("windowMs").filter(|window| !window.is_null()) {
        None => Some(DEFAULT_FUNNEL_WINDOW_MS),
        Some(Value::Number(window)) => FUNNEL_WINDOWS_MS
            .into_iter()
            .find(|offered| window.as_f64() == Some(*offered as f64)),
        Some(_) => None,
    };
    let Some(window) = window else {
        return refuse(problems::WINDOW);
    };
    let filters = read_filters(value.get("filters"))?;
    Ok(json!({ "steps": steps, "windowMs": window, "filters": filters }))
}

/// A retention table's definition: its start and return events, a period (a week when none is
/// named) and a segment (`readProductAnalyticsRetentionDefinition`).
fn read_retention(value: &Map<String, Value>) -> Result<Value, DbError> {
    let Some(start) = event_ref(value.get("startEvent")) else {
        return refuse(problems::START_EVENT);
    };
    let Some(returns) = event_ref(value.get("returnEvent")) else {
        return refuse(problems::RETURN_EVENT);
    };
    let period = match value.get("period").filter(|period| !period.is_null()) {
        None => Some("week"),
        Some(period) => period
            .as_str()
            .filter(|period| RETENTION_PERIODS.contains(period)),
    };
    let Some(period) = period else {
        return refuse(problems::PERIOD);
    };
    let filters = read_filters(value.get("filters"))?;
    Ok(json!({ "startEvent": start, "returnEvent": returns, "period": period, "filters": filters }))
}

/// The definition of a saved view of kind `view_type` as it is kept, or the first thing wrong
/// with it (`readDefinition`).
pub fn read_definition(
    view_type: Option<&Value>,
    definition: Option<&Value>,
) -> Result<Value, DbError> {
    let read = match view_type.and_then(Value::as_str) {
        Some(FUNNEL) => read_funnel,
        Some(RETENTION) => read_retention,
        _ => return refuse(problems::VIEW_TYPE),
    };
    match definition.filter(|definition| !definition.is_null()) {
        None => refuse(problems::DEFINITION),
        Some(Value::Object(definition)) => read(definition),
        Some(_) => refuse(problems::NOT_AN_OBJECT),
    }
}

/// The hooks of `RumProductAnalyticsSavedView`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RumProductAnalyticsSavedViewHooks;

/// Refuses one more saved view of `view_type` for an application that keeps as many as it may
/// (`assertApplicationHasRoom`).
async fn assert_application_has_room(
    ctx: &HookContext<'_>,
    project_id: &str,
    rum_application_id: &str,
    view_type: &Value,
) -> Result<(), DbError> {
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("rumApplicationId".to_string(), json!(rum_application_id)),
        ("viewType".to_string(), view_type.clone()),
    ]);
    let kept = ctx
        .service
        .count_by(ctx.table, query, None, &InteractionProps::root(), false)
        .await?;
    if kept.count >= MAX_SAVED_VIEWS {
        return refuse(problems::TOO_MANY);
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for RumProductAnalyticsSavedViewHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let name = read_name(data.get("name"))?;
        let definition = read_definition(data.get("viewType"), data.get("definition"))?;
        data.insert("name".to_string(), Value::String(name));
        data.insert("definition".to_string(), definition);
        let application = read_into_id_column(
            data,
            &["rumApplicationId", "rumApplication"],
            "RUM Application",
        )?;
        // The project the application was held to: the request's, else the one the write names.
        let project = create_by
            .props
            .normalized_tenant_id()
            .or_else(|| create_by.data.get("projectId").and_then(relation_id::read));
        if let (Some(project), Some(application), Some(view_type)) =
            (project, application, create_by.data.get("viewType"))
        {
            assert_application_has_room(&ctx, &project, &application, view_type).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    /// A rename is checked as a name; a new definition as one of the kind the saved view is,
    /// read from the rows the update writes. An update that names a kind names the one each
    /// row already is, or is refused.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("name") {
            let name = read_name(update_by.data.get("name"))?;
            update_by
                .data
                .insert("name".to_string(), Value::String(name));
        }
        let definition = update_by.data.get("definition").cloned();
        let sent_type = update_by.data.get("viewType").cloned();
        if definition.is_none() && sent_type.is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        if definition.as_ref().is_some_and(Value::is_null) {
            return refuse(problems::DEFINITION);
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &columns(&["_id", "viewType"]),
            )
            .await?;
        let mut kinds = BTreeSet::new();
        for row in &rows {
            let kind = row.get("viewType").and_then(Value::as_str);
            if sent_type
                .as_ref()
                .is_some_and(|sent| sent.as_str() != kind || kind.is_none())
            {
                return refuse(problems::VIEW_TYPE_FIXED);
            }
            kinds.insert(kind.unwrap_or_default().to_string());
        }
        if let Some(definition) = definition {
            if kinds.len() > 1 {
                return refuse(problems::ONE_KIND_AT_A_TIME);
            }
            if let Some(kind) = kinds.into_iter().next() {
                let kept = read_definition(Some(&Value::String(kind)), Some(&definition))?;
                update_by.data.insert("definition".to_string(), kept);
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(problem: &str) -> Result<Value, DbError> {
        Err(DbError::BadData(problem.to_string()))
    }

    fn read(kind: &str, definition: Value) -> Result<Value, DbError> {
        read_definition(Some(&json!(kind)), Some(&definition))
    }

    fn funnel(changes: Value) -> Value {
        let mut funnel = json!({
            "steps": [{ "kind": "session" }, { "kind": "custom", "name": "checkout" }],
        });
        if let (Some(funnel), Some(changes)) = (funnel.as_object_mut(), changes.as_object()) {
            funnel.extend(changes.clone());
        }
        funnel
    }

    #[test]
    fn a_funnel_is_kept_in_its_own_shape() {
        assert_eq!(
            read(
                "funnel",
                funnel(json!({
                    "extra": 1,
                    "steps": [
                        { "kind": "session", "name": "x", "extra": 1 },
                        { "kind": "page", "name": "https://shop.example.com/cart?x=1" },
                        { "kind": "custom", "name": " checkout " },
                    ],
                    "filters": [
                        { "field": "country", "key": "ignored", "value": "DE" },
                        { "field": "property", "key": " plan ", "value": "pro" },
                        { "field": "page", "value": "/caf%c3%a9" },
                    ],
                }))
            ),
            Ok(json!({
                "steps": [
                    { "kind": "session", "name": "" },
                    { "kind": "page", "name": "/cart" },
                    { "kind": "custom", "name": "checkout" },
                ],
                "windowMs": 86_400_000,
                "filters": [
                    { "field": "country", "key": "", "value": "DE" },
                    { "field": "property", "key": "plan", "value": "pro" },
                    { "field": "page", "key": "", "value": "/caf%C3%A9" },
                ],
            }))
        );
        assert_eq!(
            read("funnel", funnel(json!({ "windowMs": 3_600_000.0 })))
                .map(|kept| kept["windowMs"].clone()),
            Ok(json!(3_600_000))
        );
    }

    #[test]
    fn a_funnel_the_read_would_refuse_is_refused() {
        let step = json!({ "kind": "session" });
        for (change, problem) in [
            (json!({ "steps": [step] }), problems::STEPS),
            (json!({ "steps": vec![step.clone(); 7] }), problems::STEPS),
            (json!({ "steps": "two" }), problems::STEPS),
            (
                json!({ "steps": [step, { "kind": "click" }] }),
                problems::STEP,
            ),
            (
                json!({ "steps": [step, { "kind": "custom" }] }),
                problems::STEP,
            ),
            (
                json!({ "steps": [step, { "kind": "page", "name": " " }] }),
                problems::STEP,
            ),
            (json!({ "windowMs": 5 }), problems::WINDOW),
            (json!({ "windowMs": "86400000" }), problems::WINDOW),
            (json!({ "filters": {} }), problems::FILTERS),
            (
                json!({ "filters": vec![json!({ "field": "country", "value": "DE" }); 6] }),
                problems::FILTERS,
            ),
            (
                json!({ "filters": [{ "field": "property", "value": "pro" }] }),
                problems::FILTER,
            ),
            (
                json!({ "filters": [{ "field": "country", "value": 5 }] }),
                problems::FILTER,
            ),
            (
                json!({ "filters": [{ "field": "colour", "value": "red" }] }),
                problems::FILTER,
            ),
        ] {
            assert_eq!(
                read("funnel", funnel(change.clone())),
                refused(problem),
                "{change}"
            );
        }
    }

    #[test]
    fn a_retention_table_is_kept_in_its_own_shape() {
        let table = json!({
            "startEvent": { "kind": "session" },
            "returnEvent": { "kind": "custom", "name": "order" },
        });
        assert_eq!(
            read("retention", table.clone()),
            Ok(json!({
                "startEvent": { "kind": "session", "name": "" },
                "returnEvent": { "kind": "custom", "name": "order" },
                "period": "week",
                "filters": [],
            }))
        );
        for (column, value, problem) in [
            ("startEvent", json!(null), problems::START_EVENT),
            ("returnEvent", json!("order"), problems::RETURN_EVENT),
            ("period", json!("year"), problems::PERIOD),
        ] {
            let mut changed = table.clone();
            changed[column] = value;
            assert_eq!(read("retention", changed), refused(problem), "{column}");
        }
    }

    #[test]
    fn a_definition_is_of_a_kind() {
        assert_eq!(read("path", json!({})), refused(problems::VIEW_TYPE));
        assert_eq!(read_definition(None, None), refused(problems::VIEW_TYPE));
        assert_eq!(
            read_definition(Some(&json!("funnel")), None),
            refused(problems::DEFINITION)
        );
        assert_eq!(read("funnel", json!([])), refused(problems::NOT_AN_OBJECT));
    }

    #[test]
    fn a_name_is_there_and_short() {
        assert_eq!(
            read_name(Some(&json!("  Checkout "))),
            Ok("Checkout".to_string())
        );
        for (name, problem) in [
            (json!("  "), problems::NAME),
            (json!(5), problems::NAME),
            (json!("x".repeat(101)), problems::NAME_TOO_LONG),
        ] {
            assert_eq!(
                read_name(Some(&name)),
                Err(DbError::BadData(problem.to_string()))
            );
        }
        assert_eq!(
            read_name(None),
            Err(DbError::BadData(problems::NAME.to_string()))
        );
    }
}
