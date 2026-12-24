//! The answers of queries as both APIs write them: `{"status": "success", "data": ...}`, made as
//! text at once, which takes a fraction of the room of a tree of JSON values.

use serde::{Serialize, Serializer};

use super::{
    format_prom_value, header, EvalSeries, EvalValue, Evaluation, IntoResponse, LabelMap,
    PromEvalError, Response, SamplePoint,
};

#[derive(Serialize)]
struct Answer<R> {
    status: &'static str,
    data: Data<R>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Data<R> {
    result_type: &'static str,
    result: R,
}

/// A sample: its time in seconds, and its value as text.
struct Sample(SamplePoint);

impl Serialize for Sample {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let SamplePoint { ts_ms, value } = self.0;
        (ts_ms as f64 / 1000.0, format_prom_value(value)).serialize(serializer)
    }
}

struct Samples<'a>(&'a [SamplePoint]);

impl Serialize for Samples<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|sample| Sample(*sample)))
    }
}

#[derive(Serialize)]
struct OneValue<'a> {
    metric: &'a LabelMap,
    value: Sample,
}

#[derive(Serialize)]
struct Values<'a> {
    metric: &'a LabelMap,
    values: Samples<'a>,
}

fn matrix(series: &[EvalSeries]) -> Result<String, PromEvalError> {
    let series = series.iter().map(|series| Values {
        metric: &series.labels,
        values: Samples(&series.samples),
    });
    answer("matrix", series.collect::<Vec<_>>())
}

fn answer(result_type: &'static str, result: impl Serialize) -> Result<String, PromEvalError> {
    let answer = Answer {
        status: "success",
        data: Data {
            result_type,
            result,
        },
    };
    serde_json::to_string(&answer).map_err(|error| PromEvalError::Internal(error.to_string()))
}

/// What a query is at the first of `times_ms`.
pub(super) fn instant_answer(
    evaluation: Evaluation<'_>,
    times_ms: &[i64],
) -> Result<String, PromEvalError> {
    let ts_ms = times_ms.first().copied().unwrap_or_default();
    match evaluation.at(ts_ms)? {
        EvalValue::Scalar(samples) => {
            let nothing = SamplePoint {
                ts_ms,
                value: f64::NAN,
            };
            answer("scalar", Sample(*samples.first().unwrap_or(&nothing)))
        }
        EvalValue::Vector(series) => {
            let series = series.iter().filter_map(|series| {
                Some(OneValue {
                    metric: &series.labels,
                    value: Sample(*series.samples.first()?),
                })
            });
            answer("vector", series.collect::<Vec<_>>())
        }
        EvalValue::Matrix(series) => matrix(&series),
        EvalValue::String => Err(PromEvalError::BadData(
            "bare string literal cannot be evaluated as a metric query".to_string(),
        )),
    }
}

/// A chart of a query over `times_ms`.
pub(super) fn range_answer(
    evaluation: Evaluation<'_>,
    times_ms: &[i64],
) -> Result<String, PromEvalError> {
    matrix(&evaluation.over(times_ms)?)
}

/// An answer that is JSON already.
pub(super) fn json_response(answer: String) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], answer).into_response()
}
