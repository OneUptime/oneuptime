//! What a time server answered.

use super::*;
use crate::criteria::time_server::{clock_offset, milliseconds, stratum};
use crate::criteria::words::expected::window_of;

pub(super) fn observed(judged: Judged<'_>) -> EvaluationText {
    let window = window_of(judged.monitor_type, judged.filter);
    let window = window.map(|window| format!(" {}", window.english()));
    let window = window.unwrap_or_default();
    let cause = judged
        .cause("/ntpResponse/failureCause")
        .or_else(|| judged.cause("/failureCause"));
    let cause = cause
        .as_deref()
        .map(|cause| cause.strip_suffix('.').unwrap_or(cause));
    let server = judged.at("/ntpResponse");
    let server = server.filter(|server| truthy(server.get("isOnline")));
    let is_measured = |field: &str| judged.number(&format!("/ntpResponse/{field}"));
    let Some(server) = server else {
        let silent = match cause {
            Some(cause) => format!("The NTP server did not answer: {cause}"),
            None => "The NTP server did not answer".to_string(),
        };
        return match judged.check_on() {
            extra_check_on::NTP_IS_SYNCHRONIZED => {
                format!("{silent}, so its synchronization was not checked")
            }
            extra_check_on::NTP_STRATUM => format!("{silent}, so it reported no stratum"),
            extra_check_on::NTP_CLOCK_OFFSET => {
                format!("{silent}, so no clock offset was measured")
            }
            extra_check_on::NTP_ROOT_DISPERSION => {
                format!("{silent}, so it reported no root dispersion")
            }
            extra_check_on::NTP_RESPONSE_TIME => format!("{silent}, so there is no response time"),
            _ => format!("{silent}{window}"),
        }
        .into();
    };
    let stratum = || stratum(server).unwrap_or_else(|| "Unknown".to_string());
    match judged.check_on() {
        extra_check_on::NTP_IS_SYNCHRONIZED if truthy(server.get("isSynchronized")) => {
            let hops = is_measured("stratum").map(ou_config::js::number_to_string);
            let hops = hops.unwrap_or_else(|| "Unknown".to_string());
            format!("The NTP server is synchronized, at stratum {hops}{window}")
        }
        extra_check_on::NTP_IS_SYNCHRONIZED => {
            let why = judged
                .cause("/ntpResponse/failureCause")
                .unwrap_or_default();
            let why = why.strip_suffix('.').unwrap_or(&why);
            format!("The NTP server is not synchronized: {why}{window}")
        }
        extra_check_on::NTP_STRATUM => format!("NTP Stratum was {}{window}", stratum()),
        extra_check_on::NTP_CLOCK_OFFSET => match is_measured("clockOffsetInMs") {
            Some(offset) => format!(
                "NTP Clock Offset (in ms) was {}: the server's clock is {}{window}",
                milliseconds(offset.abs()),
                clock_offset(offset)
            ),
            None => {
                "The NTP reply carried no usable time, so no clock offset was measured".to_string()
            }
        },
        extra_check_on::NTP_ROOT_DISPERSION => match is_measured("rootDispersionInMs") {
            Some(dispersion) => format!(
                "NTP Root Dispersion (in ms) was {}{window}",
                milliseconds(dispersion)
            ),
            None => "The NTP reply carried no root dispersion".to_string(),
        },
        extra_check_on::NTP_RESPONSE_TIME => match is_measured("responseTimeInMs") {
            Some(time) => format!(
                "NTP Response Time (in ms) was {}{window}",
                milliseconds(time)
            ),
            None => "The response time of the NTP server was not recorded".to_string(),
        },
        _ => format!("The NTP server answered{window}"),
    }
    .into()
}
