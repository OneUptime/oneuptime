//! The request that a query of a REST API describes, and the rows of its answer
//! (`RestApiConnector`).

use super::answer::Cell;
use super::rows_read::{Points, RowsRead};
use axum::http::Method;
use ou_config::js_json::{JsObject, JsValue};

/// A request, and where its answer holds what a table or a chart is made of.
#[derive(Debug)]
pub(super) struct RestQuery {
    /// What stands behind the URL of the data source.
    pub(super) path: String,
    pub(super) method: Method,
    pub(super) body: Option<String>,
    rows_path: Option<String>,
    timestamp_field: Option<String>,
    value_field: Option<String>,
    series_field: Option<String>,
    label_fields: Vec<String>,
}

impl RestQuery {
    /// # Errors
    /// With the field that is not what it has to be.
    pub(super) fn read(query: &JsValue) -> Result<Self, String> {
        let query = query.as_object().ok_or_else(|| {
            format!(
                "Query must be a JSON object describing the request, but found {}.",
                kind_of(Some(query))
            )
        })?;
        Ok(Self {
            path: path_of(query.get("path"))?,
            method: method_of(query.get("method"))?,
            body: body_of(query.get("body"))?,
            rows_path: text_of(query, "rowsPath")?,
            timestamp_field: text_of(query, "timestampField")?,
            value_field: text_of(query, "valueField")?,
            series_field: text_of(query, "seriesField")?,
            label_fields: label_fields_of(query.get("labelFields"))?,
        })
    }

    /// The fields that a chart is made of: its time, and its number.
    ///
    /// # Errors
    /// When the query does not name them.
    pub(super) fn chart_fields(&self) -> Result<(&str, &str), String> {
        let fields = self.timestamp_field.as_deref();
        fields.zip(self.value_field.as_deref()).ok_or_else(|| {
            "Time-series REST API queries require \"timestampField\" and \"valueField\" in the \
             request descriptor so rows can be mapped to chart points."
                .to_string()
        })
    }

    /// The points of a chart: a row each that has a time and a number.
    ///
    /// # Errors
    /// When the answer has no rows where the query says they are.
    pub(super) fn time_series(
        &self,
        answer: &JsValue,
        max_points: usize,
    ) -> Result<JsValue, String> {
        let (time, value) = self.chart_fields()?;
        let rows = self.rows_of(answer)?;
        let cell =
            |row: &JsObject, field: &str| Cell::Json(row.get(field).cloned().unwrap_or_default());
        let mut points = Points::up_to(max_points);
        points.are_cut = rows.len() > max_points;
        for row in rows.into_iter().take(max_points) {
            let (Some(time), Some(value)) = (cell(row, time).time(), cell(row, value).value())
            else {
                continue;
            };
            let label = |name: &str, field: &str| {
                let text = cell(row, field).label();
                (name.to_string(), JsValue::String(text))
            };
            let series = self.series_field.iter();
            let labels: JsObject = series
                .map(|field| label("series", field))
                .chain(self.label_fields.iter().map(|field| label(field, field)))
                .collect();
            if !points.keep(time, value, &labels) {
                break;
            }
        }
        points.into_time_series()
    }

    /// The rows of a table.
    ///
    /// # Errors
    /// When the answer has no rows where the query says they are, or they are too large.
    pub(super) fn table(&self, answer: &JsValue, max_rows: usize) -> Result<JsValue, String> {
        let mut rows = RowsRead::up_to(max_rows);
        for row in self.rows_of(answer)? {
            let cells = row
                .iter()
                .map(|(name, value)| (name, Cell::Json(value.clone())));
            if !rows.keep(cells.collect()) {
                break;
            }
        }
        Ok(rows.into_rows()?.into_table())
    }

    fn rows_of<'a>(&self, answer: &'a JsValue) -> Result<Vec<&'a JsObject>, String> {
        let place = match &self.rows_path {
            Some(path) => format!("\"{path}\""),
            None => "the response root".to_string(),
        };
        let mut found = Some(answer);
        for name in self.rows_path.iter().flat_map(|path| path.split('.')) {
            if name.is_empty() {
                return Err(format!(
                    "Request descriptor field \"rowsPath\" ({}) contains an empty segment.",
                    place.trim_matches('"')
                ));
            }
            let is_index = name.bytes().all(|sign| sign.is_ascii_digit());
            found = match found {
                Some(JsValue::Array(items)) if is_index => {
                    name.parse().ok().and_then(|index: usize| items.get(index))
                }
                Some(JsValue::Object(fields)) => fields.get(name),
                other => {
                    return Err(format!(
                        "Could not read \"{name}\" of rowsPath {place}: expected an object at \
                         that point of the response, but found {}.",
                        kind_of(other)
                    ))
                }
            };
        }
        let Some(JsValue::Array(rows)) = found else {
            return Err(format!(
                "Expected {place} to be an array of rows, but found {}. Set \"rowsPath\" to the \
                 dot path of the rows array (for example \"data.items\").",
                kind_of(found)
            ));
        };
        let rows = rows.iter().enumerate().map(|(index, row)| {
            row.as_object().ok_or_else(|| {
                format!(
                    "Expected every row at {place} to be a JSON object, but the row at index \
                     {index} is {}.",
                    kind_of(Some(row))
                )
            })
        });
        rows.collect()
    }
}

/// The path of a request, which stays below the URL of the data source.
fn path_of(path: Option<&JsValue>) -> Result<String, String> {
    let path = match path {
        None => "/",
        Some(JsValue::String(path)) => path.as_str(),
        Some(other) => {
            return Err(format!(
                "Request descriptor field \"path\" must be a string, but found {}.",
                kind_of(Some(other))
            ))
        }
    };
    // As a URL is read, which leaves these signs out.
    let read = path.replace(['\t', '\n', '\r'], "").to_ascii_lowercase();
    if read.starts_with("http://") || read.starts_with("https://") {
        return Err(
            "Request descriptor field \"path\" must be a relative path on the data source base \
             URL: absolute http(s):// URLs are not allowed."
                .to_string(),
        );
    }
    if !read.starts_with('/') {
        return Err(format!(
            "Request descriptor field \"path\" must start with \"/\" (got \"{path}\")."
        ));
    }
    if read.starts_with("//") {
        return Err(
            "Request descriptor field \"path\" must not start with \"//\": protocol-relative URLs \
             are not allowed."
                .to_string(),
        );
    }
    let read = read.replace("%2e", ".").replace("%5c", "\\");
    if read.split(['/', '\\', '?', '#']).any(|name| name == "..") {
        return Err(
            "Request descriptor field \"path\" must not contain \"..\" segments.".to_string(),
        );
    }
    Ok(path.to_string())
}

fn method_of(method: Option<&JsValue>) -> Result<Method, String> {
    let method = match method {
        None => return Ok(Method::GET),
        Some(JsValue::String(method)) => method,
        Some(other) => {
            return Err(format!(
                "Request descriptor field \"method\" must be \"GET\" or \"POST\", but found {}.",
                kind_of(Some(other))
            ))
        }
    };
    match method.trim().to_ascii_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        _ => Err(format!(
            "Request descriptor field \"method\" must be \"GET\" or \"POST\" (got \"{method}\")."
        )),
    }
}

fn body_of(body: Option<&JsValue>) -> Result<Option<String>, String> {
    match body {
        None => Ok(None),
        Some(JsValue::String(text)) => Ok(Some(text.clone())),
        Some(body) if body.is_object_like() => serde_json::to_string(body)
            .map(Some)
            .map_err(|error| format!("The \"body\" of the request cannot be sent: {error}")),
        Some(other) => Err(format!(
            "Request descriptor field \"body\" must be a JSON object or a string, but found {}.",
            kind_of(Some(other))
        )),
    }
}

fn text_of(query: &JsObject, field: &str) -> Result<Option<String>, String> {
    match query.get(field) {
        None => Ok(None),
        Some(JsValue::String(text)) if !text.trim().is_empty() => Ok(Some(text.clone())),
        other => Err(format!(
            "Request descriptor field \"{field}\" must be a non-empty string, but found {}.",
            kind_of(other)
        )),
    }
}

fn label_fields_of(fields: Option<&JsValue>) -> Result<Vec<String>, String> {
    let Some(fields) = fields else {
        return Ok(Vec::new());
    };
    let fields = fields.as_array().ok_or_else(|| {
        format!(
            "Request descriptor field \"labelFields\" must be an array of strings, but found {}.",
            kind_of(Some(fields))
        )
    })?;
    let names = fields.iter().map(|field| match field {
        JsValue::String(name) if !name.trim().is_empty() => Ok(name.clone()),
        other => Err(format!(
            "Request descriptor field \"labelFields\" must contain only non-empty strings, but \
             found {}.",
            kind_of(Some(other))
        )),
    });
    names.collect()
}

/// What a value is, as a sentence names it.
fn kind_of(value: Option<&JsValue>) -> &'static str {
    match value {
        None => "undefined (the field is missing)",
        Some(JsValue::Null) => "null",
        Some(JsValue::Bool(_)) => "a boolean",
        Some(JsValue::Number(_)) => "a number",
        Some(JsValue::String(_)) => "a string",
        Some(JsValue::Array(_)) => "an array",
        Some(JsValue::Object(_)) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn read(query: Value) -> Result<RestQuery, String> {
        RestQuery::read(&query.into())
    }

    #[test]
    fn a_query_stays_below_the_url_of_its_data_source() -> Result<(), String> {
        for path in [
            "/",
            "/api/stats?from=1&to=2",
            "/a..b/%2e/c",
            "/x?of=%2e%2e%",
        ] {
            assert_eq!(read(json!({ "path": path }))?.path, path);
        }
        assert_eq!(read(json!({}))?.path, "/");
        for (path, said) in [
            (
                json!("https://other.example.com/"),
                "absolute http(s):// URLs",
            ),
            (
                json!("HTTP://other.example.com/"),
                "absolute http(s):// URLs",
            ),
            (
                json!("api/stats"),
                "must start with \"/\" (got \"api/stats\")",
            ),
            (json!("//other.example.com/"), "must not start with \"//\""),
            (json!("/../admin"), "\"..\" segments"),
            (json!("/a/%2E%2e/b"), "\"..\" segments"),
            (json!("/a%5c..%5Cb"), "\"..\" segments"),
            (json!("/a\\..\\b"), "\"..\" segments"),
            (json!("/a/.\t./b"), "\"..\" segments"),
            (json!(["/a"]), "must be a string, but found an array"),
        ] {
            let refused = read(json!({ "path": path })).err().unwrap_or_default();
            assert!(refused.contains(said), "{path}: {refused}");
        }
        Ok(())
    }

    #[test]
    fn a_query_that_describes_no_request_says_which_field_it_is() {
        for (query, said) in [
            (
                json!([1]),
                "Query must be a JSON object describing the request, but found an array.",
            ),
            (
                json!({ "method": "PUT" }),
                "Request descriptor field \"method\" must be \"GET\" or \"POST\" (got \"PUT\").",
            ),
            (
                json!({ "method": 1 }),
                "Request descriptor field \"method\" must be \"GET\" or \"POST\", but found a \
                 number.",
            ),
            (
                json!({ "body": null }),
                "Request descriptor field \"body\" must be a JSON object or a string, but found \
                 null.",
            ),
            (
                json!({ "rowsPath": "" }),
                "Request descriptor field \"rowsPath\" must be a non-empty string, but found a \
                 string.",
            ),
            (
                json!({ "labelFields": "region" }),
                "Request descriptor field \"labelFields\" must be an array of strings, but found \
                 a string.",
            ),
            (
                json!({ "labelFields": [true] }),
                "Request descriptor field \"labelFields\" must contain only non-empty strings, \
                 but found a boolean.",
            ),
        ] {
            assert_eq!(read(query.clone()).err().as_deref(), Some(said), "{query}");
        }
    }

    #[test]
    fn an_answer_without_rows_says_what_it_has_instead() -> Result<(), String> {
        let answer: JsValue = json!({ "data": [{ "items": [{ "n": 1 }, 2] }], "n": 5 }).into();
        for (path, said) in [
            (
                None,
                "Expected the response root to be an array of rows, but found an object.",
            ),
            (
                Some("n"),
                "Expected \"n\" to be an array of rows, but found a number.",
            ),
            (
                Some("data.7"),
                "Expected \"data.7\" to be an array of rows, but found undefined (the field is \
                 missing).",
            ),
            (
                Some("n.items"),
                "Could not read \"items\" of rowsPath \"n.items\": expected an object at that \
                 point of the response, but found a number.",
            ),
            (
                Some("data..items"),
                "\"rowsPath\" (data..items) contains an empty segment.",
            ),
            (
                Some("data.0.items"),
                "Expected every row at \"data.0.items\" to be a JSON object, but the row at index \
                 1 is a number.",
            ),
        ] {
            let query = path.map_or(json!({}), |path| json!({ "rowsPath": path }));
            let refused = read(query)?.table(&answer, 10).err().unwrap_or_default();
            assert!(refused.contains(said), "{path:?}: {refused}");
        }
        Ok(())
    }
}
