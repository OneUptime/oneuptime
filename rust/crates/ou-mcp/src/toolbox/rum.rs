//! Real user monitoring: the applications people use, and how quickly their pages show
//! (`Common/Server/Utils/AI/Toolbox/RumTools.ts`).

use std::collections::HashMap;

use chrono::Duration;
use ou_ai::read_widgets::{Column, ReadWidget};
use ou_ai::setup_actions::words::Sentence;
use serde_json::{json, Map, Value};

use super::args::{Args, TimeRange};
use super::citation::{window_words, CitationTarget};
use super::error::ToolError;
use super::metrics::aggregate;
use super::read::{
    between, contains, moment, moment_text, number, plain, round2, rows_of, text, Page, Reader,
};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::shown::{cells_with, figure, named, window as window_of};
use super::ToolOutput;
use crate::caller::parse_node_uuid;

/// A web vital, as the RUM overview reads it (`WebVitalDefinitions`).
struct Vital {
    key: &'static str,
    unit: &'static str,
    /// From what average it needs improvement, and from what it is poor.
    thresholds: (f64, f64),
    /// The names its metric goes by, the one preferred first.
    names: [&'static str; 4],
}

const VITALS: [Vital; 5] = [
    Vital {
        key: "lcp",
        unit: "ms",
        thresholds: (2500.0, 4000.0),
        names: [
            "web_vital.lcp",
            "browser.largest_contentful_paint",
            "largest_contentful_paint",
            "web.vitals.lcp",
        ],
    },
    Vital {
        key: "inp",
        unit: "ms",
        thresholds: (200.0, 500.0),
        names: [
            "web_vital.inp",
            "browser.interaction_to_next_paint",
            "interaction_to_next_paint",
            "web.vitals.inp",
        ],
    },
    Vital {
        key: "cls",
        unit: "score",
        thresholds: (0.1, 0.25),
        names: [
            "web_vital.cls",
            "browser.cumulative_layout_shift",
            "cumulative_layout_shift",
            "web.vitals.cls",
        ],
    },
    Vital {
        key: "fcp",
        unit: "ms",
        thresholds: (1800.0, 3000.0),
        names: [
            "web_vital.fcp",
            "browser.first_contentful_paint",
            "first_contentful_paint",
            "web.vitals.fcp",
        ],
    },
    Vital {
        key: "ttfb",
        unit: "ms",
        thresholds: (800.0, 1800.0),
        names: [
            "web_vital.ttfb",
            "browser.time_to_first_byte",
            "time_to_first_byte",
            "web.vitals.ttfb",
        ],
    },
];

impl Vital {
    fn rating(&self, average: f64) -> &'static str {
        let (warn, danger) = self.thresholds;
        if average < warn {
            "Good"
        } else if average < danger {
            "Needs improvement"
        } else {
            "Poor"
        }
    }
}

/// The application an argument names; refused when it names none.
fn application_id<'a>(args: &Args<'a>) -> Result<Option<&'a str>, ToolError> {
    if args.raw("rumApplicationId").is_none() {
        return Ok(None);
    }
    args.string("rumApplicationId")
        .filter(|id| parse_node_uuid(id).is_some())
        .map(Some)
        .ok_or_else(|| ToolError::bad_data("rumApplicationId must be a valid UUID."))
}

fn application_page(id: &str) -> CitationTarget {
    CitationTarget::page("RumApplicationView").with("rumApplicationId", id)
}

/// The clients an application runs in, and what the Dashboard calls its statuses and a vital's
/// ratings.
const CLIENTS: [(&str, &str); 2] = [("browser", "Browser"), ("mobile", "Mobile")];
const STATUSES: [(&str, &str); 3] = [
    ("Receiving data", "Receiving data"),
    ("No recent traffic", "No recent traffic"),
    ("Waiting for data", "Waiting for data"),
];
const RATINGS: [(&str, &str); 3] = [
    ("Good", "Good"),
    ("Needs improvement", "Needs improvement"),
    ("Poor", "Poor"),
];

/// An application's status as its pill says it (`getRumApplicationStatus`): one nobody uses for a
/// while is not disconnected.
fn status_of(application: &Map<String, Value>) -> &'static str {
    let collector = text(application, "otelCollectorStatus").unwrap_or_default();
    if ["connected", "active"].contains(&collector.to_lowercase().as_str()) {
        "Receiving data"
    } else if plain(application, "lastSeenAt").and_then(moment).is_some() {
        "No recent traffic"
    } else {
        "Waiting for data"
    }
}

/// `query_rum_applications`: the project's applications by name, and whether data comes from each.
pub(super) async fn query_rum_applications(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let id = application_id(&args)?;
    let mut query = Map::from_iter([("projectId".to_owned(), json!(read.project_id()))]);
    if let Some(id) = id {
        query.insert("_id".to_owned(), json!(id));
    }
    if let Some(words) = args.string("nameSearch") {
        query.insert("name".to_owned(), contains(words));
    }
    let page = match id {
        Some(_) => Page::first(1),
        None => Page {
            limit: u32::try_from(args.number("limit", 25, 1, 50)).unwrap_or(25),
            skip: u32::try_from(args.number("skip", 0, 0, 500)).unwrap_or(0),
        },
    };
    let applications = read
        .records(
            "RumApplication",
            Value::Object(query),
            json!({
                "_id": true, "name": true, "clientType": true, "sdkLanguage": true,
                "otelCollectorStatus": true, "lastSeenAt": true,
            }),
            json!({ "name": "ASC" }),
            page,
        )
        .await?;
    let rows: Vec<Row> = applications
        .iter()
        .map(|application| {
            let value = |key: &str| plain(application, key).cloned().unwrap_or(Value::Null);
            vec![
                ("id", value("_id")),
                ("name", value("name")),
                ("clientType", value("clientType")),
                ("sdkLanguage", value("sdkLanguage")),
                ("status", json!(status_of(application))),
                ("lastSeenAt", moment_text(application, "lastSeenAt")),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if id.is_none() && rows.len() == page.limit as usize {
        result.text.push_str(
            "\nThe result may contain more applications; increase skip to read the next page.",
        );
        result.is_truncated = true;
    }
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("name", "Application"),
            Column::text("clientType", "Client"),
            Column::text("status", "Status"),
        ];
        let cells = cells_with(&rows, &columns, |key, value| match key {
            "clientType" => named(value, &CLIENTS),
            "status" => named(value, &STATUSES),
            _ => value.into(),
        });
        ReadWidget::table(&Sentence::plain("RUM applications"), &columns, cells)
    });
    Ok(ToolOutput::of(
        result,
        Sentence::of(
            "RUM applications ({{count}} found)",
            vec![("count", figure(rows.len()))],
        ),
        match id {
            Some(id) => application_page(id),
            None => CitationTarget::page("RumApplications"),
        },
    )
    .showing(table))
}

/// `names`' values over `window` for an application, by name.
async fn by_name(
    read: Reader<'_>,
    application: &str,
    names: &[&str],
    aggregation: &str,
    window: TimeRange,
) -> Result<HashMap<String, f64>, ToolError> {
    // Both ends of a filter are in it: a millisecond less keeps the two windows apart.
    let end = window.end - Duration::milliseconds(1);
    let query = Map::from_iter([
        ("primaryEntityId".to_owned(), json!(application)),
        ("primaryEntityType".to_owned(), json!("RealUserMonitor")),
        (
            "name".to_owned(),
            json!({ "_type": "Includes", "value": names }),
        ),
        ("time".to_owned(), between(window.start, end)),
    ]);
    let answer = aggregate(
        read,
        aggregation,
        &query,
        window,
        json!({
            "aggregationInterval": "Total",
            "groupBy": { "name": true },
            "sort": { "name": "ASC" },
            "limit": names.len() + 1,
        }),
    )
    .await?;
    if answer.get("truncated").and_then(Value::as_bool) == Some(true) {
        return Err(ToolError::bad_data(
            "The web vitals query returned incomplete data. Retry with a shorter time range.",
        ));
    }
    Ok(rows_of(&answer, "data")
        .iter()
        .filter_map(|row| Some((text(row, "name")?, number(row, "value")?)))
        .filter(|(_, value)| *value >= 0.0)
        .collect())
}

/// `query_rum_web_vitals`: an application's web vitals over a window, rated, against the window
/// before it.
pub(super) async fn query_rum_web_vitals(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let id = application_id(&args)?.ok_or_else(|| {
        ToolError::bad_data("rumApplicationId is required. Use query_rum_applications to find it.")
    })?;
    let vital = args.string("vital");
    let vitals: Vec<&Vital> = VITALS
        .iter()
        .filter(|known| vital.is_none_or(|asked| known.key == asked))
        .collect();
    if vitals.is_empty() {
        return Err(ToolError::bad_data(
            "Invalid vital. Use lcp, inp, cls, fcp or ttfb.",
        ));
    }
    let window = args.time_range(24, 30)?;
    // The application as the caller reads it, before any of its telemetry.
    let application = read
        .records(
            "RumApplication",
            json!({ "_id": id, "projectId": read.project_id() }),
            json!({ "_id": true }),
            json!({}),
            Page::first(1),
        )
        .await?;
    if application.is_empty() {
        return Err(ToolError::bad_data(
            "The RUM application was not found or is not accessible.",
        ));
    }

    let before = TimeRange {
        start: window.start - (window.end - window.start),
        end: window.start,
    };
    let names: Vec<&str> = vitals.iter().flat_map(|vital| vital.names).collect();
    let (now, then, now_counted, then_counted) = futures::try_join!(
        by_name(read, id, &names, "Avg", window),
        by_name(read, id, &names, "Avg", before),
        by_name(read, id, &names, "Count", window),
        by_name(read, id, &names, "Count", before),
    )?;
    let counted = |counts: &HashMap<String, f64>, name: &str| {
        counts.get(name).copied().filter(|count| *count > 0.0)
    };
    let mut missing: Vec<String> = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    for vital in vitals {
        let key = vital.key.to_uppercase();
        // The first of its names with data. Only a count says an average was observed: an
        // interval of a histogram with nothing in it averages zero, as a page that never moved
        // does.
        let found = vital
            .names
            .iter()
            .find_map(|name| Some((*name, *now.get(*name)?, counted(&now_counted, name)?)));
        let Some((name, average, observations)) = found else {
            missing.push(key);
            continue;
        };
        // Of the same name alone: two can be told of by different visitors.
        let observed_before = counted(&then_counted, name);
        let previous = observed_before.and_then(|_| then.get(name).copied());
        let change = previous
            .filter(|previous| *previous > 0.0)
            .map(|previous| round2((average - previous) / previous * 100.0));
        rows.push(vec![
            ("vital", json!(key)),
            ("metricName", json!(name)),
            ("average", json!(average)),
            ("observations", json!(observations)),
            ("unit", json!(vital.unit)),
            ("rating", json!(vital.rating(average))),
            ("previousAverage", json!(previous)),
            (
                "previousObservations",
                json!(observed_before.filter(|_| previous.is_some())),
            ),
            ("changePercent", json!(change)),
        ]);
    }
    let mut result = serialize_rows(&rows, HIDE_ALL);
    let missing = match missing.is_empty() {
        true => "none".to_owned(),
        false => missing.join(", "),
    };
    result.text = format!(
        "{}\nCurrent window: {}. Previous window: {}. Window ends are exclusive.\nMissing vitals: {missing}. Ratings apply to range averages, not p75. Percentage change is unavailable when the same metric has no previous data or its previous average is zero.",
        result.text,
        window_words(window.start, window.end),
        window_words(before.start, before.end),
    );
    let values = window_of(window.start, window.end);
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("vital", "Vital"),
            Column::number("average", "Average"),
            Column::text("unit", "Unit"),
            Column::text("rating", "Rating"),
            Column::number("previousAverage", "Previous average"),
            Column::number("changePercent", "Change (%)"),
        ];
        let cells = cells_with(&rows, &columns, |key, value| match key {
            "rating" => named(value, &RATINGS),
            _ => value.into(),
        });
        ReadWidget::table(&Sentence::plain("RUM web vitals"), &columns, cells).saying(
            &Sentence::of("Averages · {{start}} – {{end}}", values.clone()),
        )
    });
    Ok(ToolOutput::of(
        result,
        Sentence::of("RUM web vitals, {{start}} – {{end}}", values),
        application_page(id),
    )
    .showing(table))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolbox::read::object;

    #[test]
    fn a_vital_is_rated_by_its_average() {
        let rated = |key: &str, average: f64| {
            VITALS
                .iter()
                .find(|vital| vital.key == key)
                .map(|vital| vital.rating(average))
        };
        for (key, average, wanted) in [
            ("lcp", 2499.0, "Good"),
            ("lcp", 2500.0, "Needs improvement"),
            ("lcp", 4000.0, "Poor"),
            ("cls", 0.0, "Good"),
            ("cls", 0.2, "Needs improvement"),
            ("ttfb", 1800.0, "Poor"),
        ] {
            assert_eq!(rated(key, average), Some(wanted), "{key} {average}");
        }
    }

    #[test]
    fn an_application_nobody_uses_is_not_disconnected() {
        for (application, wanted) in [
            (
                json!({ "otelCollectorStatus": "Connected" }),
                "Receiving data",
            ),
            (
                json!({ "otelCollectorStatus": "disconnected", "lastSeenAt": "2026-01-01T00:00:00Z" }),
                "No recent traffic",
            ),
            (json!({ "otelCollectorStatus": null }), "Waiting for data"),
        ] {
            assert_eq!(status_of(&object(application)), wanted);
        }
    }
}
