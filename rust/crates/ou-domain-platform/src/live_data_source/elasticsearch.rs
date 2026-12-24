//! What is asked of Elasticsearch for a chart and for a table, and what they make of its answer
//! (`ElasticsearchConnector`).

use super::answer::{Cell, Rows};
use super::prometheus_and_loki::Most;
use super::rows_read::{Points, RowsRead};
use super::sql_cells::NamedCells;
use chrono::{DateTime, Utc};
use ou_config::js::trim;
use ou_config::js_json::{js_to_string, JsObject, JsValue};

/// How many columns a table of documents has: one for each of the first fields.
const MOST_COLUMNS: usize = 50;

/// What a bucket has that is no aggregation of its own.
const FIELDS_OF_A_BUCKET: [&str; 3] = ["key", "key_as_string", "doc_count"];

/// Asks for the buckets alone, as a chart is made of nothing else.
pub(super) fn ask_for_buckets(search: &mut JsObject) {
    search.insert("size".to_string(), JsValue::Number(0.0));
}

/// Asks for as many documents as the query names and a table may have. Without a number of its
/// own Elasticsearch gives ten.
pub(super) fn ask_for_documents(search: &mut JsObject, max_rows: usize) {
    let most = max_rows as f64;
    let size = match search.get("size") {
        Some(JsValue::Number(size)) if *size >= 0.0 => size.floor().min(most),
        _ => most,
    };
    search.insert("size".to_string(), JsValue::Number(size));
}

/// An aggregation with its buckets.
struct Buckets<'a> {
    aggregation: String,
    buckets: &'a [JsValue],
}

/// The first aggregation in `fields` that has a list of buckets.
fn first_buckets(fields: &JsObject) -> Option<Buckets<'_>> {
    fields.iter().find_map(|(aggregation, value)| {
        let buckets = value.get("buckets")?.as_array()?;
        Some(Buckets {
            aggregation,
            buckets,
        })
    })
}

/// The points of a chart: a bucket of time each, in one series, or in one for each term of an
/// aggregation around them.
///
/// # Errors
/// When the answer has no buckets of time.
pub(super) fn elasticsearch_time_series(answer: &JsValue, most: Most) -> Result<JsValue, String> {
    let aggregations = answer.get("aggregations").and_then(JsValue::as_object);
    let outer = aggregations
        .and_then(first_buckets)
        .ok_or_else(|| no_buckets_of_time(None))?;
    let first = outer.buckets.iter().find_map(JsValue::as_object);
    let is_of_terms = first.is_some_and(|first| first_buckets(first).is_some());
    // The buckets of each series, and the label that names it.
    let series: Vec<(JsObject, &[JsValue])> = if is_of_terms {
        let terms = outer.buckets.iter().take(most.series);
        let terms = terms.filter_map(JsValue::as_object);
        let series = terms.filter_map(|term| {
            let label = (outer.aggregation.clone(), name_of_a_term(term).into());
            Some((JsObject::from_iter([label]), first_buckets(term)?.buckets))
        });
        series.collect()
    } else {
        vec![(JsObject::new(), outer.buckets)]
    };

    let (mut has_buckets, mut has_times) = (false, false);
    let mut points = Points::up_to(most.points);
    points.are_cut = is_of_terms && outer.buckets.len() > most.series;
    'series: for (labels, buckets) in &series {
        for bucket in buckets.iter().filter_map(JsValue::as_object) {
            has_buckets = true;
            let Some(time) = time_of_a_bucket(bucket) else {
                continue;
            };
            has_times = true;
            let Some(value) = value_of_a_bucket(bucket) else {
                continue;
            };
            if !points.keep(time, value, labels) {
                break 'series;
            }
        }
    }
    if has_buckets && !has_times {
        return Err(no_buckets_of_time(Some(&outer.aggregation)));
    }
    points.into_time_series()
}

fn no_buckets_of_time(aggregation: Option<&str>) -> String {
    let what = aggregation.map_or_else(
        || "Elasticsearch response contained no date_histogram aggregation".to_string(),
        |aggregation| {
            format!(
                "The \"{aggregation}\" aggregation does not look like a date_histogram (bucket \
                 keys are not timestamps)"
            )
        },
    );
    format!(
        "{what}. Chart queries must include a date_histogram aggregation under \"aggs\" \
         (optionally wrapped in a terms aggregation for one series per term); keyed bucket \
         responses (\"keyed\": true) are not supported. Use the Table widget for hit lists."
    )
}

/// Milliseconds since 1970, or a date.
fn time_of_a_bucket(bucket: &JsObject) -> Option<DateTime<Utc>> {
    let key = bucket.get("key");
    if let Some(JsValue::Number(milliseconds)) = key {
        return DateTime::from_timestamp_millis(*milliseconds as i64);
    }
    let text = bucket.get("key_as_string").and_then(JsValue::as_str);
    let text = trim(text.or_else(|| key.and_then(JsValue::as_str))?);
    let is_a_date = text.len() >= 10
        && (text.bytes().take(10).enumerate()).all(|(place, sign)| match place {
            4 | 7 => sign == b'-',
            _ => sign.is_ascii_digit(),
        });
    is_a_date.then(|| Cell::text(text).time())?
}

/// The number of the first aggregation in it that has one, or how many documents it holds.
fn value_of_a_bucket(bucket: &JsObject) -> Option<f64> {
    let number = |value: Option<&JsValue>| Cell::Json(value?.clone()).value();
    let mut aggregations = bucket
        .iter()
        .filter(|(name, _)| !FIELDS_OF_A_BUCKET.contains(&name.as_str()));
    aggregations
        .find_map(|(_, value)| {
            let has_buckets = value.get("buckets").and_then(JsValue::as_array).is_some();
            number(value.get("value").filter(|_| !has_buckets))
        })
        .or_else(|| number(bucket.get("doc_count")))
}

fn name_of_a_term(term: &JsObject) -> String {
    match term.get("key_as_string") {
        Some(JsValue::String(name)) => name.clone(),
        _ => match term.get("key") {
            None | Some(JsValue::Null) => "(unset)".to_string(),
            Some(key) => js_to_string(key),
        },
    }
}

/// The rows of a table: a document each, with its own fields behind its id and its index.
///
/// # Errors
/// When the answer is none of a search.
pub(super) fn elasticsearch_table(answer: &JsValue, max_rows: usize) -> Result<JsValue, String> {
    let hits = answer.get("hits");
    let documents = hits.and_then(|hits| hits.get("hits")?.as_array()).ok_or(
        "Elasticsearch response is missing hits.hits: expected a standard _search response.",
    )?;
    let mut rows = RowsRead::under(Rows::with_columns_up_to(MOST_COLUMNS), max_rows);
    for document in documents.iter().filter_map(JsValue::as_object) {
        let of_its_own = |name: &str| {
            let value = document.get(name).cloned().unwrap_or_default();
            (name.to_string(), Cell::Json(value))
        };
        let mut row: NamedCells = vec![of_its_own("_id"), of_its_own("_index")];
        let source = document.get("_source").and_then(JsValue::as_object);
        let fields = source.map(JsObject::iter).into_iter().flatten();
        let fields = fields.filter(|(name, _)| !["_id", "_index"].contains(&name.as_str()));
        row.extend(fields.map(|(name, value)| (name, Cell::Json(value.clone()))));
        if !rows.keep(row) {
            break;
        }
    }
    let mut rows = rows.into_rows()?;
    // It gives no more than it was asked for, and says how many there are.
    let found = match hits.and_then(|hits| hits.get("total")) {
        Some(JsValue::Number(found)) => Some(*found),
        Some(total) => match total.get("value") {
            Some(JsValue::Number(found)) => Some(*found),
            _ => None,
        },
        None => None,
    };
    let read = rows.len();
    rows.are_cut |= read >= max_rows && found.is_some_and(|found| found > read as f64);
    Ok(rows.into_table())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const MOST: Most = Most {
        series: 2,
        points: 3,
    };

    fn chart(aggregations: Value) -> Result<JsValue, String> {
        let answer = json!({ "aggregations": aggregations }).into();
        elasticsearch_time_series(&answer, MOST)
    }

    #[test]
    fn a_search_asks_for_what_its_widget_shows_in_the_words_of_the_query() {
        for (size, asked) in [
            (json!(null), 1_000.0),
            (json!(25), 25.0),
            (json!(25.7), 25.0),
            (json!(0), 0.0),
            (json!(-1), 1_000.0),
            (json!("25"), 1_000.0),
            (json!(9_999), 1_000.0),
        ] {
            let mut search = JsObject::from([("size", (&size).into()), ("query", "q".into())]);
            ask_for_documents(&mut search, 1_000);
            assert_eq!(search.get("size"), Some(&JsValue::Number(asked)), "{size}");
            assert_eq!(search.keys(), ["size", "query"]);
        }
        let mut search = JsObject::from([("query", "q".into()), ("aggs", "a".into())]);
        ask_for_buckets(&mut search);
        assert_eq!(search.get("size"), Some(&JsValue::Number(0.0)));
        assert_eq!(search.keys(), ["query", "aggs", "size"]);
    }

    #[test]
    fn a_bucket_is_a_point_with_its_first_number_or_its_documents() -> Result<(), String> {
        let buckets = json!([
            { "key": 1798189200000_i64, "key_as_string": "25/12/2026", "doc_count": 4,
              "by_host": { "buckets": [], "value": 9 }, "p95": { "values": {} },
              "total": { "value": 1.5 } },
            { "key_as_string": "2026-12-25T09:01:00Z", "doc_count": 5, "total": { "value": null } },
            { "key": "2026-12-25", "doc_count": 6 },
            { "key": "later", "doc_count": 7 },
        ]);
        let read = json!([
            { "timestamp": "2026-12-25T09:00:00.000Z", "value": 1.5 },
            { "timestamp": "2026-12-25T09:01:00.000Z", "value": 5 },
            { "timestamp": "2026-12-25T00:00:00.000Z", "value": 6 },
        ]);
        let answer =
            chart(json!({ "count": { "value": 3 }, "per_minute": { "buckets": buckets } }))?;
        assert_eq!(answer, json!({ "data": read, "truncated": false }));

        let none = chart(json!({ "per_minute": { "buckets": [] } }))?;
        assert_eq!(none, json!({ "data": [], "truncated": false }));
        Ok(())
    }

    #[test]
    fn a_term_is_a_series_under_the_name_of_its_aggregation() -> Result<(), String> {
        let term = |key: Value, points: i64| {
            let buckets = (0..points).map(|n| json!({ "key": 1798189200000 + n, "doc_count": n }));
            let mut term = json!({ "over_time": { "buckets": buckets.collect::<Vec<_>>() } });
            term["key"] = key;
            term
        };
        let of = |terms: Value| chart(json!({ "by_status": { "buckets": terms } }));
        let answer = of(json!([term(json!(200), 1), term(json!(null), 1)]))?;
        assert_eq!(
            answer["data"][0]["attributes"],
            json!({ "by_status": "200" })
        );
        assert_eq!(
            answer["data"][1]["attributes"],
            json!({ "by_status": "(unset)" })
        );
        assert_eq!(answer["truncated"], json!(false));

        let mut named = term(json!(1), 1);
        named["key_as_string"] = json!("true");
        let answer = of(json!([named]))?;
        assert_eq!(
            answer["data"][0]["attributes"],
            json!({ "by_status": "true" })
        );

        for (terms, points, are_cut) in [
            (json!([term(json!("a"), 3)]), 3, false),
            (json!([term(json!("a"), 4)]), 3, true),
            (
                json!([
                    term(json!("a"), 1),
                    term(json!("b"), 1),
                    term(json!("c"), 1)
                ]),
                2,
                true,
            ),
        ] {
            let answer = of(terms)?;
            assert_eq!(answer["data"].as_array().map(<[_]>::len), Some(points));
            assert_eq!(answer["truncated"], json!(are_cut));
        }
        Ok(())
    }

    #[test]
    fn an_answer_without_times_says_what_a_chart_needs() {
        let keyed = json!({ "per_minute": { "buckets": { "a": { "doc_count": 1 } } } });
        let of_terms = json!({ "by_host": { "buckets": [{ "key": "web-01", "doc_count": 1 }] } });
        for (aggregations, said) in [
            (
                json!(null),
                "Elasticsearch response contained no date_histogram aggregation. ",
            ),
            (
                keyed,
                "Elasticsearch response contained no date_histogram aggregation. ",
            ),
            (
                of_terms,
                "The \"by_host\" aggregation does not look like a date_histogram (bucket keys are \
                 not timestamps). ",
            ),
        ] {
            let refused = chart(aggregations).err().unwrap_or_default();
            assert!(refused.starts_with(said), "{refused}");
            assert!(
                refused.ends_with("Use the Table widget for hit lists."),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_table_of_documents_has_their_first_fields_and_says_when_there_are_more(
    ) -> Result<(), String> {
        // As text, in which the fields of a document keep their order.
        let hit = |n: usize| {
            format!(
                r#"{{"_id":"d{n}","_index":"logs","_source":{{"msg":"ok","tags":["a"],"_id":"its own","n":{n}}}}}"#
            )
        };
        let answer = |total: &Value, hits: usize| {
            let hits = (0..hits).map(hit).collect::<Vec<_>>().join(",");
            let text = format!(r#"{{"hits":{{"total":{total},"hits":[{hits}]}}}}"#);
            ou_config::js_json::parse(&text).unwrap_or_default()
        };
        let column = |name: &str, kind: &str| json!({ "key": name, "title": name, "type": kind });
        assert_eq!(
            elasticsearch_table(&answer(&json!({ "value": 1 }), 1), 2)?,
            json!({
                "columns": [
                    column("_id", "Text"), column("_index", "Text"), column("msg", "Text"),
                    column("tags", "Json"), column("n", "Number"),
                ],
                "rows": [{ "_id": "d0", "_index": "logs", "msg": "ok", "tags": "[\"a\"]", "n": 0 }],
                "truncated": false,
            })
        );
        for (total, hits, are_cut) in [
            (json!({ "value": 2 }), 2, false),
            (json!({ "value": 3, "relation": "eq" }), 2, true),
            (json!(3), 2, true),
            // As many as the query asked for.
            (json!(3), 1, false),
            (json!(null), 3, true),
        ] {
            let table = elasticsearch_table(&answer(&total, hits), 2)?;
            assert_eq!(table["truncated"], json!(are_cut), "{total} {hits}");
        }

        let wide: serde_json::Map<String, Value> =
            (0..60).map(|n| (format!("f{n:02}"), json!(n))).collect();
        let wide = json!({ "hits": { "hits": [{ "_source": wide }] } }).into();
        let columns = elasticsearch_table(&wide, 2)?["columns"].clone();
        assert_eq!(columns.as_array().map(<[_]>::len), Some(50));
        assert_eq!(columns[49]["key"], "f47");

        let refused = elasticsearch_table(&json!({ "took": 3 }).into(), 2).err();
        assert_eq!(
            refused.as_deref(),
            Some("Elasticsearch response is missing hits.hits: expected a standard _search response.")
        );
        Ok(())
    }
}
