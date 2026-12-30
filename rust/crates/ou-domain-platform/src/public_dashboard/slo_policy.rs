//! Public dashboard SLO widget targeting, SLO history policy bounds, and SLO record formatting.

use super::*;
use ou_db_ch::{validate_and_canonicalize_timezone, AggregationInterval};

/// Target objective resolved from an `Slo` widget (`PublicDashboardSloWidgetTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SloWidgetTarget {
    /// Pinned directly to a `ServiceLevelObjective._id`.
    Pinned(Uuid),
    /// Bound to a toolbar variable whose single selected value names an SLO.
    Selected(String),
}

/// Validated configuration of one public `Slo` widget (`PublicDashboardSloWidgetConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloWidgetConfig {
    /// Target SLO (pinned ID or toolbar-selected name).
    pub target: SloWidgetTarget,
    /// Metric series (`"Sli"`, `"ErrorBudgetRemaining"`, `"BurnRate"`).
    pub slo_metric: &'static str,
    /// Display mode (`"Tile"` or `"Chart"`).
    pub display_type: &'static str,
}

/// Returns the toolbar variable ID that an `Slo` widget follows (`serviceLevelObjectiveVariableId`),
/// or `None` when the widget is pinned to `serviceLevelObjectiveId` or names no variable.
pub fn slo_widget_followed_variable_id(widget: &Value) -> Option<String> {
    let args = widget.get("arguments").and_then(Value::as_object)?;
    if let Some(raw_slo_id) = args.get("serviceLevelObjectiveId") {
        let is_empty =
            raw_slo_id.is_null() || raw_slo_id.as_str().is_some_and(|s| s.trim().is_empty());
        if !is_empty {
            return None;
        }
    }
    let raw_var_id = args.get("serviceLevelObjectiveVariableId")?;
    if raw_var_id.is_null() || raw_var_id.as_str().is_some_and(str::is_empty) {
        return None;
    }
    let var_id = read_widget_id(Some(raw_var_id))?;
    let trimmed = var_id.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Reads and validates an `Slo` widget's configuration (`PublicDashboardSloWidget.readConfig`).
pub fn read_slo_widget_config(
    widget: &Value,
    variables: &[Value],
) -> Result<SloWidgetConfig, PlatformError> {
    let args = widget
        .get("arguments")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let target = resolve_slo_widget_target(&args, variables)?;
    let slo_metric = match args.get("sloMetric") {
        None | Some(Value::Null) => "Sli",
        Some(Value::String(s)) if s.is_empty() => "Sli",
        Some(Value::String(s)) => match s.as_str() {
            "Sli" => "Sli",
            "ErrorBudgetRemaining" => "ErrorBudgetRemaining",
            "BurnRate" => "BurnRate",
            _ => {
                return Err(PlatformError::BadData(
                    "Dashboard widget sloMetric is invalid.".to_string(),
                ));
            }
        },
        _ => {
            return Err(PlatformError::BadData(
                "Dashboard widget sloMetric is invalid.".to_string(),
            ));
        }
    };

    let display_type = match args.get("displayType") {
        None | Some(Value::Null) => "Tile",
        Some(Value::String(s)) if s.is_empty() => "Tile",
        Some(Value::String(s)) => match s.as_str() {
            "Tile" => "Tile",
            "Chart" => "Chart",
            _ => {
                return Err(PlatformError::BadData(
                    "Dashboard widget displayType is invalid.".to_string(),
                ));
            }
        },
        _ => {
            return Err(PlatformError::BadData(
                "Dashboard widget displayType is invalid.".to_string(),
            ));
        }
    };

    Ok(SloWidgetConfig {
        target,
        slo_metric,
        display_type,
    })
}

pub(super) fn resolve_slo_widget_target(
    args: &Map<String, Value>,
    variables: &[Value],
) -> Result<SloWidgetTarget, PlatformError> {
    if let Some(raw_slo_id) = args.get("serviceLevelObjectiveId") {
        let is_empty =
            raw_slo_id.is_null() || raw_slo_id.as_str().is_some_and(|s| s.trim().is_empty());
        if !is_empty {
            let Some(id_str) = read_non_empty_id(Some(raw_slo_id)) else {
                return Err(PlatformError::BadData(
                    PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
                ));
            };
            let Some(uuid) = read_valid_uuid(&id_str) else {
                return Err(PlatformError::BadData(
                    "Invalid serviceLevelObjectiveId UUID on SLO widget.".to_string(),
                ));
            };
            return Ok(SloWidgetTarget::Pinned(uuid));
        }
    }

    let Some(raw_var_id) = args.get("serviceLevelObjectiveVariableId") else {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
        ));
    };
    if raw_var_id.is_null() || raw_var_id.as_str().is_some_and(str::is_empty) {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
        ));
    }
    let Some(var_id) = read_widget_id(Some(raw_var_id)) else {
        return Err(PlatformError::BadData(
            "Dashboard widget serviceLevelObjectiveVariableId is invalid.".to_string(),
        ));
    };
    let var_id = var_id.trim();
    if var_id.is_empty() {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
        ));
    }
    if var_id.len() > MAX_VARIABLE_ID_LENGTH {
        return Err(PlatformError::BadData(
            "Dashboard widget serviceLevelObjectiveVariableId is invalid.".to_string(),
        ));
    }

    let Some(var_obj) = variables.iter().find_map(|v| {
        let obj = v.as_object()?;
        let id = read_non_empty_id(obj.get("id"))?;
        (id == var_id).then_some(obj)
    }) else {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_VARIABLE_MISSING_MESSAGE.to_string(),
        ));
    };

    let mut chosen: Vec<String> = Vec::new();
    if let Some(arr) = var_obj.get("selectedValues").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !s.eq_ignore_ascii_case("All") && !chosen.iter().any(|c| c == s) {
                    chosen.push(s.to_string());
                }
            }
        }
    }
    if chosen.is_empty() {
        if let Some(s) = var_obj
            .get("selectedValue")
            .or_else(|| var_obj.get("defaultValue"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("All"))
        {
            chosen.push(s.to_string());
        }
    }

    if chosen.is_empty() {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE.to_string(),
        ));
    }
    if chosen.len() > 1 {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_MULTIPLE_SELECTION_MESSAGE.to_string(),
        ));
    }
    let Some(slo_name) = chosen.into_iter().next() else {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE.to_string(),
        ));
    };
    if slo_name.len() > MAX_SLO_NAME_LENGTH {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE.to_string(),
        ));
    }
    Ok(SloWidgetTarget::Selected(slo_name))
}

/// Validated SLO history aggregation policy (`PublicDashboardSloHistoryPolicyResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloHistoryPolicy {
    /// Target SLO resolved from the widget (never from caller query).
    pub target: SloWidgetTarget,
    /// ClickHouse `SloHistory.metricName` (`sli.percent`, `error.budget.remaining.percent`, `burn.rate`).
    pub metric_name: &'static str,
    /// Clamped window start timestamp.
    pub start_date: DateTime<Utc>,
    /// Window end timestamp.
    pub end_date: DateTime<Utc>,
    /// The size of a point, worked out from the window (`getSloChartAggregationInterval`).
    pub interval: AggregationInterval,
    /// The reader's time zone, which a point of a day begins in; UTC without one.
    pub timezone: Option<String>,
}

/// Maps `SloWidgetMetric` to ClickHouse `SloHistory.metricName` (`getSloHistoryMetricName`).
pub fn get_slo_history_metric_name(slo_metric: &str) -> &'static str {
    match slo_metric {
        "ErrorBudgetRemaining" => "error.budget.remaining.percent",
        "BurnRate" => "burn.rate",
        _ => "sli.percent",
    }
}

pub(super) fn parse_wire_datetime(
    val: Option<&Value>,
    key: &str,
) -> Result<DateTime<Utc>, PlatformError> {
    let raw_str = match val {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(obj)) => {
            if obj.get("_type").and_then(Value::as_str) == Some("DateTime") {
                obj.get("value").and_then(Value::as_str)
            } else {
                None
            }
        }
        _ => None,
    };
    let Some(text) = raw_str.filter(|s| s.len() <= 128) else {
        return Err(PlatformError::BadData(format!(
            "Public dashboard SLO history {key} is not a valid date."
        )));
    };
    DateTime::parse_from_rfc3339(text)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| {
            PlatformError::BadData(format!(
                "Public dashboard SLO history {key} is not a valid date."
            ))
        })
}

/// Builds and validates `PublicDashboardSloHistoryPolicy` for one Chart SLO widget.
pub fn build_slo_history_policy(
    widget: &Value,
    variables: &[Value],
    requested_aggregate_by: &Value,
) -> Result<SloHistoryPolicy, PlatformError> {
    let config = read_slo_widget_config(widget, variables)?;
    if config.display_type != "Chart" {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CHART_MESSAGE.to_string(),
        ));
    }

    let Some(agg_obj) = requested_aggregate_by.as_object() else {
        return Err(PlatformError::BadData(
            "aggregateBy must be an object.".to_string(),
        ));
    };

    let start_date = parse_wire_datetime(agg_obj.get("startTimestamp"), "startTimestamp")?;
    let end_date = parse_wire_datetime(agg_obj.get("endTimestamp"), "endTimestamp")?;

    if start_date >= end_date {
        return Err(PlatformError::BadData(
            "Public dashboard SLO history range is invalid.".to_string(),
        ));
    }

    let total_minutes = (end_date - start_date).num_minutes();
    let clamped_start = if total_minutes > MAX_SLO_HISTORY_WINDOW_MINUTES {
        end_date - Duration::minutes(MAX_SLO_HISTORY_WINDOW_MINUTES)
    } else {
        start_date
    };
    let range_minutes = (end_date - clamped_start).num_minutes();

    let interval = if range_minutes <= 12 * 60 {
        AggregationInterval::FiveMinutes
    } else if range_minutes <= 3 * 24 * 60 {
        AggregationInterval::ThirtyMinutes
    } else if range_minutes <= 45 * 24 * 60 {
        AggregationInterval::Hour
    } else {
        AggregationInterval::Day
    };

    Ok(SloHistoryPolicy {
        target: config.target,
        metric_name: get_slo_history_metric_name(config.slo_metric),
        start_date: clamped_start,
        end_date,
        interval,
        timezone: read_chart_timezone(agg_obj.get("timezone"))?,
    })
}

/// The time zone a public chart is asked to draw its days in (`AggregateUtil.readTimezone`):
/// `None` when the request names none, and a refusal for anything that is not the name of a zone.
pub(crate) fn read_chart_timezone(
    requested: Option<&Value>,
) -> Result<Option<String>, PlatformError> {
    let Some(requested) = requested.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let refusal = || {
        PlatformError::BadData(
            "timezone must be a time zone name from the list OneUptime supports, such as America/New_York."
                .to_string(),
        )
    };
    let name = requested.as_str().ok_or_else(refusal)?;
    let zone = validate_and_canonicalize_timezone(name).map_err(|_| refusal())?;
    Ok(Some(zone))
}

/// Formats an in-memory [`SloRecord`] using strictly the public SLO columns allowed by
/// `PublicDashboardResourceListPolicy`.
pub fn format_public_slo_record(slo: &SloRecord) -> Value {
    let slo_status = match slo.status {
        SloStatus::Healthy => "Healthy",
        SloStatus::AtRisk => "At Risk",
        SloStatus::BudgetExhausted => "Budget Exhausted",
        SloStatus::Waiting => "Waiting",
        SloStatus::Misconfigured => "Misconfigured",
        SloStatus::Paused => "Paused",
    };
    let sli_type = match slo.sli_type {
        SliType::MonitorUptime => "Monitor Uptime",
        SliType::RequestSuccess => "Request Success",
        SliType::RequestLatency => "Request Latency",
        SliType::Metric => "Metric",
    };
    json!({
        "_id": slo.id,
        "name": slo.name,
        "targetPercentage": slo.target_percentage,
        "currentSliPercentage": Value::Null,
        "errorBudgetRemainingPercentage": Value::Null,
        "errorBudgetRemainingSeconds": Value::Null,
        "currentBurnRate": Value::Null,
        "sloStatus": slo_status,
        "sliType": sli_type,
        "errorBudgetRemainingEvents": Value::Null,
        "serviceHours": Value::Null,
        "serviceHoursTimezone": Value::Null,
    })
}
