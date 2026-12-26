//! What a request asks of the gate, read as Node reads it (`CanaryGateAPI.ts`,
//! `ProgressiveDelivery.ts`): its body and its query, under the names Argo Rollouts and Flagger
//! send, and each setting in them. What cannot be read is refused in the words that say what to
//! send instead.

use super::analyzer::Thresholds;
use super::answer::Decision;
use axum::http::{header, HeaderMap, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_config::js::{number, trim, truthy, value_to_string};
use ou_database_agent::js::is_js_uuid;
use ou_security::log_parsers::js::js_date_parse;
use serde_json::{Map, Value};
use url::form_urlencoded;

/// What a body that is no JSON is refused with (`INVALID_JSON_BODY_MESSAGE`).
const NOT_JSON: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

/// The minutes before its end a window covers when a request names no start, and the least and
/// most it may ask for (`…_CANARY_GATE_WINDOW_MINUTES`).
const WINDOW_MINUTES: f64 = 15.0;
const LEAST_WINDOW_MINUTES: f64 = 1.0;
const MOST_WINDOW_MINUTES: f64 = 1440.0;

/// The statuses a gate that does not pass may answer with
/// (`ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES`).
const STOPPING_STATUSES: [StatusCode; 5] = [
    StatusCode::CONFLICT,
    StatusCode::PRECONDITION_FAILED,
    StatusCode::UNPROCESSABLE_ENTITY,
    StatusCode::INTERNAL_SERVER_ERROR,
    StatusCode::SERVICE_UNAVAILABLE,
];

/// Who may be named as rolling the canary out (`ProgressiveDeliveryProvider`).
const PROVIDERS: [&str; 5] = [
    "ArgoRollouts",
    "Flagger",
    "LaunchDarkly",
    "Unleash",
    "OpenFeatureWebhook",
];

/// The fields of a request: of its body, of its query, or of both.
pub(crate) type Fields = Map<String, Value>;

/// The canary a request says it is about, as the answer repeats it.
#[derive(Debug, Clone, Default)]
pub(super) struct Rollout {
    pub(super) name: Option<String>,
    pub(super) namespace: Option<String>,
    pub(super) phase: Option<String>,
}

/// What a request asks of the gate (`ParsedCanaryGateRequest`).
#[derive(Debug, Clone)]
pub(super) struct GateRequest {
    /// The project it names, which must be the caller's.
    pub(super) project_id: Option<String>,
    /// The service's id, as it was sent.
    pub(super) service_id: String,
    pub(super) baseline_version: String,
    pub(super) canary_version: String,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    /// The attribute that holds a version, when it is not the usual one.
    pub(super) version_attribute: Option<String>,
    pub(super) bucket_seconds: Option<f64>,
    /// Whether the service's processor and memory are weighed too.
    pub(super) includes_saturation: bool,
    pub(super) thresholds: Thresholds,
    /// What is decided of a canary with too little data, and of a marginal one.
    pub(super) on_insufficient_data: Decision,
    pub(super) on_marginal: Decision,
    /// Whether `/evaluate` says by its status too that the canary does not pass.
    pub(super) says_by_status: bool,
    /// The statuses of a canary that fails, and of one that is held.
    pub(super) fail_status: Option<StatusCode>,
    pub(super) hold_status: Option<StatusCode>,
    pub(super) rollout: Rollout,
}

/// The body's media type in lower case, without its parameters. SCIM's JSON is JSON.
fn media_type(headers: &HeaderMap) -> String {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if content_type.contains("application/scim+json") {
        return "application/json".to_string();
    }
    let media_type = content_type.split(';').next().unwrap_or_default();
    media_type.trim().to_ascii_lowercase()
}

/// The fields of a request's body, as Node's body parsers and `readObjectBody` leave them: of
/// JSON, or of a form. A body of any other type, and a list, has none.
pub(crate) fn read_body(headers: &HeaderMap, raw: &[u8]) -> Result<Fields, String> {
    let text = String::from_utf8_lossy(raw);
    match media_type(headers).as_str() {
        "application/x-www-form-urlencoded" => return Ok(read_query(&text)),
        "application/json" => {}
        _ => return Ok(Fields::new()),
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.is_empty() {
        return Ok(Fields::new());
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(fields)) => Ok(fields),
        Ok(Value::Array(_)) => Ok(Fields::new()),
        _ => Err(NOT_JSON.to_string()),
    }
}

/// The fields of a query, or of a form, as Express reads them (`qs`): a name sent twice holds a
/// list of its values, and `analyzerConfig[passThreshold]` the `passThreshold` of an object. No
/// setting of the gate lies deeper than that.
pub(crate) fn read_query(query: &str) -> Fields {
    let mut fields = Fields::new();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let value = Value::String(value.into_owned());
        let nested = name
            .strip_suffix(']')
            .and_then(|name| name.split_once('['))
            .filter(|(parent, _)| !parent.is_empty());
        match nested {
            Some((parent, "")) => add_field(&mut fields, parent, Value::Array(vec![value])),
            Some((parent, child)) => {
                let object = fields
                    .entry(parent)
                    .or_insert_with(|| Value::Object(Fields::new()));
                if let Value::Object(children) = object {
                    add_field(children, child, value);
                }
            }
            None => add_field(&mut fields, &name, value),
        }
    }
    fields
}

/// Adds `value` as `name`, in one list with what `name` holds already.
fn add_field(fields: &mut Fields, name: &str, value: Value) {
    let as_list = |value| match value {
        Value::Array(values) => values,
        value => vec![value],
    };
    match fields.get_mut(name) {
        Some(held) => {
            let mut values = as_list(held.take());
            values.extend(as_list(value));
            *held = Value::Array(values);
        }
        None => {
            fields.insert(name.to_string(), value);
        }
    }
}

/// A field's text without the white space around it; none when that leaves nothing
/// (`readOptionalTrimmedString`).
fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

/// Fills in `name` unless it holds something already.
fn fill_in(fields: &mut Fields, name: &str, value: Option<String>) {
    let holds_nothing = !fields.get(name).is_some_and(truthy);
    if let Some(value) = value.filter(|_| holds_nothing) {
        fields.insert(name.to_string(), Value::String(value));
    }
}

/// What Argo Rollouts asks (`parseArgoRolloutsWebhookPayload`): its body before its query, and a
/// rollout's own names for its two versions.
pub(super) fn argo_rollouts_fields(query: Fields, body: Fields) -> Fields {
    let mut fields = query;
    fields.extend(body);
    let stable = text(fields.get("stableVersion")).or_else(|| text(fields.get("stableHash")));
    let canary = text(fields.get("canaryHash"));
    fill_in(&mut fields, "baselineVersion", stable);
    fill_in(&mut fields, "canaryVersion", canary);
    if text(fields.get("rolloutName")).is_none() {
        if let Some(name) = text(fields.get("name")) {
            fields.insert("rolloutName".to_string(), Value::String(name));
        }
    }
    if !fields.get("provider").is_some_and(truthy) {
        fields.remove("provider");
    }
    fields
}

/// What Flagger asks, and the canary it says it asks of (`parseFlaggerWebhookPayload`): its body
/// before the webhook's metadata, and that before its query.
pub(super) fn flagger_fields(query: Fields, body: Fields) -> (Rollout, Fields) {
    let of_either = |name: &str| text(body.get(name)).or_else(|| text(query.get(name)));
    let rollout = Rollout {
        name: of_either("name").or_else(|| text(query.get("rolloutName"))),
        namespace: of_either("namespace"),
        phase: of_either("phase"),
    };
    let mut fields = query;
    if let Some(Value::Object(metadata)) = body.get("metadata") {
        let texts = metadata
            .iter()
            .filter(|(_, value)| value.is_string() || value.is_number() || value.is_boolean())
            .map(|(name, value)| (name.clone(), Value::String(value_to_string(value))));
        fields.extend(texts);
    }
    fields.extend(body);
    fill_in(&mut fields, "rolloutName", rollout.name.clone());
    fill_in(&mut fields, "namespace", rollout.namespace.clone());
    fill_in(&mut fields, "phase", rollout.phase.clone());
    fields.remove("provider");
    (rollout, fields)
}

/// A field that was sent: `null` and an empty text are as good as none.
fn sent(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null() && value.as_str() != Some(""))
}

/// `readOptionalBoolean`.
fn read_boolean(value: Option<&Value>, name: &str) -> Result<Option<bool>, String> {
    let Some(value) = sent(value) else {
        return Ok(None);
    };
    let said = match value {
        Value::Bool(said) => Some(*said),
        Value::String(said) => match trim(said).to_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    };
    match said {
        Some(said) => Ok(Some(said)),
        None => Err(format!("{name} must be a boolean.")),
    }
}

/// `readOptionalNumber`.
fn read_number(value: Option<&Value>, name: &str) -> Result<Option<f64>, String> {
    let Some(value) = sent(value) else {
        return Ok(None);
    };
    let said = match value {
        Value::Number(said) => said.as_f64(),
        Value::String(said) => Some(number(said)),
        _ => None,
    };
    match said.filter(|said| said.is_finite()) {
        Some(said) => Ok(Some(said)),
        None => Err(format!("{name} must be a finite number.")),
    }
}

/// `readOptionalInteger`.
fn read_integer(value: Option<&Value>, name: &str) -> Result<Option<f64>, String> {
    let said = read_number(value, name)?;
    if said.is_some_and(|said| said.fract() != 0.0) {
        return Err(format!("{name} must be an integer."));
    }
    Ok(said)
}

/// `readOptionalDate`.
fn read_date(fields: &Fields, name: &str) -> Result<Option<DateTime<Utc>>, String> {
    let Some(value) = sent(fields.get(name)) else {
        return Ok(None);
    };
    match value.as_str().and_then(|said| js_date_parse(trim(said))) {
        Some(at) => Ok(Some(at)),
        None => Err(format!("{name} must be a valid ISO-8601 date.")),
    }
}

/// The window the two versions are compared in.
fn read_window(
    fields: &Fields,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
    let start = read_date(fields, "startTime")?;
    let end = read_date(fields, "endTime")?.unwrap_or(now);
    let minutes = read_number(fields.get("windowMinutes"), "windowMinutes")?;
    if minutes.is_some_and(|said| !(LEAST_WINDOW_MINUTES..=MOST_WINDOW_MINUTES).contains(&said)) {
        return Err(format!(
            "The windowMinutes field must be between {LEAST_WINDOW_MINUTES} and {MOST_WINDOW_MINUTES}. Send a window in that range, or leave it out to use {WINDOW_MINUTES} minutes."
        ));
    }
    let start = match start {
        Some(start) => start,
        None => {
            let length = minutes.unwrap_or(WINDOW_MINUTES) * 60.0 * 1000.0;
            // A date is a whole number of milliseconds, cut towards 1970.
            let start = (end.timestamp_millis() as f64 - length).trunc();
            DateTime::from_timestamp_millis(start as i64)
                .ok_or_else(|| "Valid startTime and endTime dates are required.".to_string())?
        }
    };
    if end <= start {
        return Err(
            "The endTime field must be after startTime. Send a window that starts before it ends."
                .to_string(),
        );
    }
    if end - start > Duration::hours(24) {
        return Err("Canary evaluation window cannot exceed 24 hours.".to_string());
    }
    Ok((start, end))
}

/// What a request wants decided of a canary that neither passes nor fails; to hold it when it
/// does not say.
fn read_policy(fields: &Fields, name: &str) -> Result<Decision, String> {
    let Some(value) = sent(fields.get(name)) else {
        return Ok(Decision::Hold);
    };
    value.as_str().and_then(Decision::named).ok_or_else(|| {
        format!(
            "Invalid {name} \"{}\". Expected \"hold\", \"abort\", or \"promote\".",
            value_to_string(value)
        )
    })
}

/// A status a gate that does not pass answers with.
fn read_status(fields: &Fields, name: &str) -> Result<Option<StatusCode>, String> {
    let Some(said) = read_integer(fields.get(name), name)? else {
        return Ok(None);
    };
    let status = STOPPING_STATUSES
        .iter()
        .find(|status| f64::from(status.as_u16()) == said);
    match status {
        Some(status) => Ok(Some(*status)),
        None => Err(format!(
            "The {name} field must be one of 409, 412, 422, 500, 503. Send one of those status codes, or leave it out to use the default."
        )),
    }
}

/// What the scorecard is held to (`parseAnalyzerConfig`): in `analyzerConfig`, and most of it
/// beside it too.
fn read_thresholds(fields: &Fields) -> Result<Thresholds, String> {
    let nothing = Fields::new();
    let config = match fields.get("analyzerConfig") {
        None | Some(Value::Null) => &nothing,
        Some(Value::Object(config)) => config,
        Some(_) => {
            return Err(
                "The analyzerConfig field must be an object. Send its settings as a JSON object, or leave it out to use the defaults."
                    .to_string(),
            )
        }
    };
    let of_either = |name: &str| {
        config
            .get(name)
            .filter(|value| !value.is_null())
            .or_else(|| fields.get(name))
    };
    let read_score = |name: &str| {
        let score = read_number(of_either(name), name)?;
        if score.is_some_and(|score| !(0.0..=100.0).contains(&score)) {
            return Err(format!(
                "The {name} field must be between 0 and 100. Send a score in that range, or leave it out to use the default."
            ));
        }
        Ok(score)
    };
    let pass = read_score("passThreshold")?;
    let marginal = read_score("marginalThreshold")?;
    let alpha = read_number(of_either("defaultAlpha"), "defaultAlpha")?;
    if alpha.is_some_and(|alpha| alpha <= 0.0 || alpha >= 1.0) {
        return Err(
            "The defaultAlpha field must be more than 0 and less than 1. Send a significance level such as 0.05, or leave it out to use the default."
                .to_string(),
        );
    }
    // Checked, and of no effect: each of the gate's metrics names its own.
    for name in ["defaultMinSampleSize", "defaultMinRateSampleSize"] {
        if read_integer(config.get(name), name)?.is_some_and(|size| size < 1.0) {
            return Err(format!(
                "The {name} field must be at least 1. Send a whole number of 1 or more, or leave it out to use the default."
            ));
        }
    }
    let name = "minEvaluatedWeightFraction";
    let least_weight_judged = read_number(config.get(name), name)?;
    if least_weight_judged.is_some_and(|fraction| !(0.0..=1.0).contains(&fraction)) {
        return Err(format!(
            "The {name} field must be between 0 and 1. Send a fraction in that range, or leave it out to use the default."
        ));
    }
    let name = "requireCriticalMetricsData";
    let needs_critical_metrics = read_boolean(of_either(name), name)?;

    let usual = Thresholds::default();
    Ok(Thresholds {
        pass: pass.unwrap_or(usual.pass),
        marginal: marginal.unwrap_or(usual.marginal),
        alpha: alpha.unwrap_or(usual.alpha),
        least_weight_judged: least_weight_judged.unwrap_or(usual.least_weight_judged),
        needs_critical_metrics: needs_critical_metrics.unwrap_or(usual.needs_critical_metrics),
    })
}

impl GateRequest {
    /// What `fields` ask at `now` (`parseCanaryGateRequestBody`), or what to send instead of the
    /// first of them that cannot be read.
    pub(super) fn read(fields: &Fields, now: DateTime<Utc>) -> Result<Self, String> {
        if sent(fields.get("projectId")).is_some_and(|id| !id.is_string()) {
            return Err(
                "The projectId field must be text. Send the project's ID as a string, or leave it out to use the API key's project."
                    .to_string(),
            );
        }
        let service_id = text(fields.get("serviceId")).filter(|id| is_js_uuid(id));
        let Some(service_id) = service_id else {
            return Err(
                "The serviceId field is missing or is not the ID of a service. Send the ID of the service whose canary is evaluated."
                    .to_string(),
            );
        };
        let Some(baseline_version) = text(fields.get("baselineVersion")) else {
            return Err(
                "The baselineVersion field is missing. Send the version the canary is compared with."
                    .to_string(),
            );
        };
        let Some(canary_version) = text(fields.get("canaryVersion")) else {
            return Err(
                "The canaryVersion field is missing. Send the version being rolled out."
                    .to_string(),
            );
        };
        if baseline_version == canary_version {
            return Err(
                "The baselineVersion and canaryVersion fields hold the same version. Send two different versions to compare."
                    .to_string(),
            );
        }
        let (start, end) = read_window(fields, now)?;
        let version_attribute = fields.get("versionAttributeKey");
        if sent(version_attribute).is_some_and(|key| !key.is_string()) {
            return Err(
                "The versionAttributeKey field must be text. Send the name of the attribute that holds the version, or leave it out to use the default."
                    .to_string(),
            );
        }
        let bucket_seconds =
            read_integer(fields.get("bucketSizeInSeconds"), "bucketSizeInSeconds")?;
        let read_flag = |name: &str| read_boolean(fields.get(name), name);
        let includes_saturation = read_flag("includeDefaultSaturationMetrics")?;
        let on_insufficient_data = read_policy(fields, "insufficientDataPolicy")?;
        let on_marginal = read_policy(fields, "marginalPolicy")?;
        let says_by_status = read_flag("failWithStatusCode")?;
        let fail_status = read_status(fields, "failHttpStatusCode")?;
        let hold_status = read_status(fields, "holdHttpStatusCode")?;
        if let Some(provider) = sent(fields.get("provider")) {
            if !provider
                .as_str()
                .is_some_and(|name| PROVIDERS.contains(&name))
            {
                return Err(format!(
                    "Unsupported progressive delivery provider \"{}\".",
                    value_to_string(provider)
                ));
            }
        }
        Ok(Self {
            project_id: text(fields.get("projectId")),
            service_id,
            baseline_version,
            canary_version,
            start,
            end,
            version_attribute: text(version_attribute),
            bucket_seconds,
            includes_saturation: includes_saturation.unwrap_or(false),
            on_insufficient_data,
            on_marginal,
            says_by_status: says_by_status.unwrap_or(false),
            fail_status,
            hold_status,
            rollout: Rollout {
                name: text(fields.get("rolloutName")),
                namespace: text(fields.get("namespace")),
                phase: text(fields.get("phase")),
            },
            thresholds: read_thresholds(fields)?,
        })
    }
}
