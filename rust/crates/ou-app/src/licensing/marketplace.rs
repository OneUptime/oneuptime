//! How an installation bought on a cloud marketplace is billed, as the
//! `GlobalConfig` row keeps it (`enterpriseMarketplaceBilling`), read as
//! Node's `EnterpriseMarketplaceBillingUtil`
//! (`Common/Types/EnterpriseLicense/EnterpriseMarketplaceBilling.ts`) reads
//! it: what a master admin's license answer sums up.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};

use super::CloudMarketplace;

/// The marketplace's last acceptance of a report
/// (`EnterpriseMarketplaceAcceptedReport`).
#[derive(Debug, Clone, PartialEq)]
struct AcceptedReport {
    hour_start: String,
    quantity: u64,
    report_id: String,
    accepted_at: String,
}

/// The billing state, as much of it as a license answer sums up
/// (`EnterpriseMarketplaceBillingState`).
#[derive(Debug, Clone, PartialEq)]
pub struct EnterpriseMarketplaceBillingState {
    marketplace: CloudMarketplace,
    /// The user-hours of each report still to be sent
    /// (`EnterpriseMarketplaceUsageReport.quantity`).
    pending_reports: Vec<u64>,
    carried_user_hours: u64,
    last_accepted_report: Option<AcceptedReport>,
    verified_at: Option<String>,
    refused_at: Option<String>,
    refusal: Option<String>,
    last_problem: Option<String>,
    last_problem_at: Option<String>,
}

/// The moment a date [`iso_date`] wrote names.
fn moment(text: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text?)
        .ok()
        .map(|moment| moment.with_timezone(&Utc))
}

/// A moment as JavaScript's `new Date(text)` reads the ISO 8601 forms Node
/// writes, then `toISOString` writes it (`toIsoDateOrNull`); `None` for
/// anything else. A time without an offset is read as UTC, the time zone
/// the server runs in.
fn iso_date(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str().filter(|text| !text.is_empty())?;
    let moment = DateTime::parse_from_rfc3339(text)
        .map(|moment| moment.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
                .iter()
                .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
                .map(|naive| naive.and_utc())
        })
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map(|naive| naive.and_utc())
        })?;
    Some(moment.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// A count (`toCount`): a positive finite number, rounded down; else 0.
fn count(value: Option<&Value>) -> u64 {
    match value.and_then(Value::as_f64) {
        // Positive and floored: the cast drops nothing floor() kept.
        Some(number) if number.is_finite() && number > 0.0 => number.floor() as u64,
        _ => 0,
    }
}

/// A non-empty string (`toTextOrNull`).
fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

impl EnterpriseMarketplaceBillingState {
    /// The state `value` holds (`fromJSON`): `None` unless it is version 1
    /// of a known marketplace; entries that do not read are left out.
    pub fn from_json(value: &Value) -> Option<Self> {
        let state = value.as_object()?;
        if state.get("version").and_then(Value::as_f64) != Some(1.0) {
            return None;
        }
        let marketplace = CloudMarketplace::parse(state.get("marketplace")?.as_str()?)?;
        // A report counts when it names its hour and its idempotency key.
        // Node also orders them by hour, which no summary reads.
        let pending_reports = state
            .get("pendingReports")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter(|entry| {
                iso_date(entry.get("hourStart")).is_some()
                    && text(entry.get("idempotencyKey")).is_some()
            })
            .map(|entry| count(entry.get("quantity")))
            .collect();
        let last_accepted_report = state
            .get("lastAcceptedReport")
            .and_then(Value::as_object)
            .and_then(|accepted| {
                Some(AcceptedReport {
                    hour_start: iso_date(accepted.get("hourStart"))?,
                    accepted_at: iso_date(accepted.get("acceptedAt"))?,
                    report_id: text(accepted.get("reportId"))?,
                    quantity: count(accepted.get("quantity")),
                })
            });
        Some(Self {
            marketplace,
            pending_reports,
            carried_user_hours: count(state.get("carriedUserHours")),
            last_accepted_report,
            verified_at: iso_date(state.get("verifiedAt")),
            refused_at: iso_date(state.get("refusedAt")),
            refusal: text(state.get("refusal")),
            last_problem: text(state.get("lastProblem")),
            last_problem_at: iso_date(state.get("lastProblemAt")),
        })
    }

    /// The marketplace it was bought on.
    pub fn marketplace(&self) -> CloudMarketplace {
        self.marketplace
    }

    /// When the marketplace last took the installation's usage (`verifiedAt`).
    pub fn verified_at(&self) -> Option<DateTime<Utc>> {
        moment(self.verified_at.as_deref())
    }

    /// When the marketplace last said the installation is not subscribed
    /// (`refusedAt`).
    pub fn refused_at(&self) -> Option<DateTime<Utc>> {
        moment(self.refused_at.as_deref())
    }

    /// What the marketplace said when it refused (`refusal`).
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// What a master admin is told of it (`summarize`).
    pub fn summarize(&self) -> Map<String, Value> {
        let pending_user_hours = self
            .pending_reports
            .iter()
            .fold(self.carried_user_hours, |total, quantity| {
                total.saturating_add(*quantity)
            });
        let accepted = self.last_accepted_report.as_ref().map(|accepted| {
            json!({
                "hourStart": accepted.hour_start,
                "quantity": accepted.quantity,
                "reportId": accepted.report_id,
                "acceptedAt": accepted.accepted_at,
            })
        });
        Map::from_iter([
            ("marketplace".to_string(), json!(self.marketplace.as_str())),
            ("verifiedAt".to_string(), json!(self.verified_at)),
            ("refusedAt".to_string(), json!(self.refused_at)),
            ("refusal".to_string(), json!(self.refusal)),
            ("lastAcceptedReport".to_string(), json!(accepted)),
            (
                "pendingReportCount".to_string(),
                json!(self.pending_reports.len()),
            ),
            ("pendingUserHours".to_string(), json!(pending_user_hours)),
            ("lastProblem".to_string(), json!(self.last_problem)),
            ("lastProblemAt".to_string(), json!(self.last_problem_at)),
        ])
    }
}
