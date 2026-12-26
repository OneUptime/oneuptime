//! The checks that Node names no value for. Each has the one that it is compared by here, in a
//! sentence that the Dashboard has in every language: "Packet Loss (in %) was 25".

use super::*;
use crate::criteria::words::numbers::{hundredths, snippet};
use crate::criteria::words::quoted::quoted;
use crate::criteria::{date_at, minutes_between};
use crate::metric_value::plain_number;

const DAY_IN_MS: f64 = 86_400_000.0;

pub(super) fn observed(judged: Judged<'_>) -> Option<EvaluationText> {
    if judged.check_on() == extra_check_on::EMAIL_RECEIVED_AT {
        return last_email(judged);
    }
    let check_on = judged.check_on();
    if check_on == extra_check_on::SQL_QUERY_SCALAR_VALUE && scalar(judged).is_none() {
        let error = judged.at("/sqlQueryMonitorResponse/queryError").map(quoted);
        return Some(match error.filter(|error| !error.is_empty()) {
            Some(error) => format!("The query failed: {error}").into(),
            None => "The query returned no value".into(),
        });
    }
    let value = match number(judged) {
        Some(Some(number)) => plain_number(number),
        Some(None) => return Some(format!("{check_on} was not recorded").into()),
        None => text(judged)?,
    };
    let check = SentenceValue::term(check_on);
    Some(if value.is_empty() {
        let sentence = EvaluationSentence::new("{{check}} is empty.");
        sentence.with("check", check).into()
    } else {
        let sentence = EvaluationSentence::new("{{subject}} was {{value}}");
        sentence.with("subject", check).with("value", value).into()
    })
}

fn scalar(judged: Judged<'_>) -> Option<&Value> {
    judged.at("/sqlQueryMonitorResponse/scalarValue")
}

fn last_email(judged: Judged<'_>) -> Option<EvaluationText> {
    let received_at = date_at(judged.response.get("emailReceivedAt"))?;
    let checked_at = date_at(judged.response.get("checkedAt")).unwrap_or(judged.now);
    let minutes = hundredths(minutes_between(received_at, checked_at) as f64);
    let checked_at = SentenceValue::time(checked_at).english();
    Some(format!("Last incoming email was {minutes} minutes ago (checked at {checked_at}).").into())
}

/// The number that the check is compared by. `None` for a check that is no number, and for one
/// that is and has none, `Some(None)`.
fn number(judged: Judged<'_>) -> Option<Option<f64>> {
    let first = |fields: [&str; 2]| fields.iter().find_map(|field| judged.number(field));
    let load = |minutes: &str| {
        let load = format!("/basicInfrastructureMetrics/loadMetrics/load{minutes}");
        judged
            .number(&load)
            .or_else(|| judged.number(&format!("{load}m")))
    };
    // An agent leaves out a share of 0.
    let share = |metrics: &str, fields: [&str; 2]| {
        let metrics = judged.at(&format!("/basicInfrastructureMetrics/{metrics}"))?;
        let share = fields.iter().find_map(|field| metrics.get(field)?.as_f64());
        Some(share.unwrap_or(0.0))
    };
    let of_answer = |answer: &str| first([answer, "/responseTimeInMs"]);
    Some(match judged.check_on() {
        check_on::PACKET_LOSS_PERCENT => judged.number("/pingResponse/packetLossPercent"),
        check_on::JITTER => judged.number("/pingResponse/jitterInMs"),
        check_on::PORT_DNS_LOOKUP_TIME => judged.number("/portTimings/dnsLookupInMs"),
        check_on::PORT_TCP_CONNECT_TIME => judged.number("/portTimings/tcpConnectInMs"),
        extra_check_on::LOAD_AVERAGE_1M => load("1"),
        extra_check_on::LOAD_AVERAGE_5M => load("5"),
        extra_check_on::LOAD_AVERAGE_15M => load("15"),
        extra_check_on::CPU_IO_WAIT_PERCENT => {
            share("cpuMetrics", ["timeIoWaitPercent", "ioWaitPercent"])
        }
        extra_check_on::SWAP_USAGE_PERCENT => {
            share("memoryMetrics", ["swapPercentUsed", "swapPercentUsed"])
        }
        extra_check_on::DNS_RESPONSE_TIME => of_answer("/dnsResponse/responseTimeInMs"),
        extra_check_on::DNSSEC_SIGNATURE_EXPIRES_IN_DAYS => {
            judged.number("/dnssecResponse/daysUntilSignatureExpiry")
        }
        extra_check_on::DOMAIN_EXPIRES_DAYS_IN => judged
            .number("/domainResponse/daysUntilExpiry")
            .or_else(|| {
                let expires_at = date_at(judged.at("/domainResponse/expiresDate"))?;
                let left = (expires_at - judged.now).num_milliseconds() as f64;
                Some((left / DAY_IN_MS).ceil())
            }),
        extra_check_on::SQL_QUERY_ROW_COUNT => judged.number("/sqlQueryMonitorResponse/rowCount"),
        extra_check_on::SQL_QUERY_EXECUTION_TIME => {
            of_answer("/sqlQueryMonitorResponse/responseTimeInMs")
        }
        extra_check_on::EXT_STATUS_ACTIVE_INCIDENTS => {
            Some(judged.count("/externalStatusPageResponse/activeIncidentCount"))
        }
        extra_check_on::EXT_STATUS_RESPONSE_TIME => {
            of_answer("/externalStatusPageResponse/responseTimeInMs")
        }
        _ => return None,
    })
}

/// The text that the check is compared by, empty when it has none. `None` for a check that is no
/// text, and for an email of a monitor whose records may not quote it.
fn text(judged: Judged<'_>) -> Option<String> {
    let whole = |pointer: &str| judged.at(pointer).map(quoted).unwrap_or_default();
    let each = |pointer: &str, written: &dyn Fn(&Value) -> String| {
        let items = judged.at(pointer).and_then(Value::as_array);
        let items: Vec<String> = items.into_iter().flatten().map(written).collect();
        listed(&items)
    };
    let field = |item: &Value, field: &str| item.get(field).map(quoted).unwrap_or_default();
    Some(match judged.check_on() {
        extra_check_on::DNS_RECORD_VALUE => {
            each("/dnsResponse/records", &|record| field(record, "value"))
        }
        extra_check_on::DOMAIN_REGISTRAR => whole("/domainResponse/registrar"),
        extra_check_on::DOMAIN_NAME_SERVER => each("/domainResponse/nameServers", &quoted),
        extra_check_on::DOMAIN_STATUS_CODE => each("/domainResponse/domainStatus", &quoted),
        extra_check_on::SQL_QUERY_SCALAR_VALUE => scalar(judged).map(quoted)?,
        extra_check_on::SQL_QUERY_ERROR => whole("/sqlQueryMonitorResponse/queryError"),
        extra_check_on::EXT_STATUS_OVERALL => whole("/externalStatusPageResponse/overallStatus"),
        extra_check_on::EXT_STATUS_COMPONENT => each(
            "/externalStatusPageResponse/componentStatuses",
            &|component| {
                format!(
                    "{}: {}",
                    field(component, "name"),
                    field(component, "status")
                )
            },
        ),
        extra_check_on::EMAIL_SUBJECT
        | extra_check_on::EMAIL_FROM
        | extra_check_on::EMAIL_TO
        | extra_check_on::EMAIL_BODY
            if !judged.quotes_content =>
        {
            return None;
        }
        extra_check_on::EMAIL_SUBJECT => whole("/emailSubject"),
        extra_check_on::EMAIL_FROM => whole("/emailFrom"),
        extra_check_on::EMAIL_TO => whole("/emailTo"),
        extra_check_on::EMAIL_BODY => snippet(&whole("/emailBody")),
        _ => return None,
    })
}
