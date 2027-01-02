//! What a filter that is not met found instead (`MonitorCriteriaObservationBuilder.ts`): "CPU Usage
//! (in %) was 12.3% across 4 cores."

mod certificate;
pub(in crate::criteria) mod database;
pub(in crate::criteria) mod device;
mod others;
pub(in crate::criteria) mod probes;
pub(in crate::criteria) mod profiles;
mod request;
mod script;
mod server;
pub(super) mod telemetry;
mod time_server;

use super::compared::NumberStyle;
use super::numbers::listed;
use super::quoted::why_it_failed;
use crate::criteria::{check_on, js_number, js_string, monitor_type, truthy};
use crate::criteria_types::extra_check_on;
use chrono::{DateTime, Utc};
use ou_monitor_text::evaluation_sentence::{EvaluationSentence, EvaluationText, SentenceValue};
use serde_json::{Map, Value};

/// A filter and the check it was judged on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Judged<'a> {
    pub(crate) monitor_type: &'a str,
    pub(crate) filter: &'a Map<String, Value>,
    pub(crate) response: &'a Value,
    /// Whether the monitor lets a record quote what it was answered with.
    pub(crate) quotes_content: bool,
    pub(crate) now: DateTime<Utc>,
}

impl<'a> Judged<'a> {
    pub(super) fn check_on(self) -> &'a str {
        self.asked("checkOn")
    }

    fn filter_type(self) -> &'a str {
        self.asked("filterType")
    }

    fn asked(self, key: &str) -> &'a str {
        let asked = self.filter.get(key).and_then(Value::as_str);
        asked.unwrap_or_default().trim()
    }

    /// What the check has at `pointer`; nothing where that is null.
    fn at(self, pointer: &str) -> Option<&'a Value> {
        let value = self.response.pointer(pointer);
        value.filter(|value| !value.is_null())
    }

    fn number(self, pointer: &str) -> Option<f64> {
        self.at(pointer)?.as_f64()
    }

    /// A count that the check has, 0 where it has none.
    fn count(self, pointer: &str) -> f64 {
        self.number(pointer).unwrap_or(0.0)
    }

    fn text(self, pointer: &str) -> Option<&'a str> {
        let text = self.at(pointer)?.as_str().map(str::trim);
        text.filter(|text| !text.is_empty())
    }

    /// Why something failed, when the check has it at `pointer`.
    fn cause(self, pointer: &str) -> Option<String> {
        self.text(pointer).map(why_it_failed)
    }
}

/// What the filter found. `None` where the check has nothing to say of it.
pub(crate) fn observed(judged: Judged<'_>) -> Option<EvaluationText> {
    match judged.check_on() {
        check_on::IS_ONLINE if judged.monitor_type == monitor_type::SERVER => {
            Some(server::last_report(judged))
        }
        check_on::IS_ONLINE => request::is_online(judged),
        check_on::IS_REQUEST_TIMEOUT => Some(request::is_timeout(judged)),
        check_on::RESPONSE_TIME => Some(request::response_time(judged)),
        check_on::RESPONSE_STATUS_CODE => Some(request::status_code(judged)),
        check_on::RESPONSE_HEADER | check_on::RESPONSE_HEADER_VALUE | check_on::RESPONSE_BODY => {
            request::content(judged, "Response")
        }
        check_on::REQUEST_HEADER | check_on::REQUEST_HEADER_VALUE | check_on::REQUEST_BODY => {
            request::content(judged, "Request")
        }
        check_on::INCOMING_REQUEST => request::last_heartbeat(judged),
        check_on::JAVASCRIPT_EXPRESSION => Some(script::expression(judged)),
        extra_check_on::CPU_USAGE_PERCENT => Some(server::cpu(judged)),
        extra_check_on::MEMORY_USAGE_PERCENT => Some(server::memory(judged)),
        extra_check_on::DISK_USAGE_PERCENT => Some(server::disk(judged)),
        extra_check_on::SERVER_PROCESS_NAME
        | extra_check_on::SERVER_PROCESS_COMMAND
        | extra_check_on::SERVER_PROCESS_PID => server::process(judged),
        check_on::EXPIRES_IN_HOURS
        | check_on::EXPIRES_IN_DAYS
        | check_on::IS_SELF_SIGNED_CERTIFICATE
        | check_on::IS_EXPIRED_CERTIFICATE
        | check_on::IS_VALID_CERTIFICATE
        | check_on::IS_NOT_A_VALID_CERTIFICATE
        | check_on::IS_REVOKED_CERTIFICATE
        | check_on::SUPPORTS_POST_QUANTUM_KEY_EXCHANGE => Some(certificate::observed(judged)),
        extra_check_on::RESULT_VALUE => Some(script::result(judged)),
        extra_check_on::ERROR => Some(script::error(judged)),
        extra_check_on::EXECUTION_TIME => Some(script::execution_time(judged)),
        extra_check_on::SCREEN_SIZE_TYPE => Some(script::pages(judged, "screenSizeType")),
        extra_check_on::BROWSER_TYPE => Some(script::pages(judged, "browserType")),
        extra_check_on::LOG_COUNT => telemetry::logs(judged),
        extra_check_on::SPAN_COUNT => telemetry::spans(judged),
        extra_check_on::SECURITY_EVENT_COUNT => telemetry::security_events(judged),
        extra_check_on::PROFILE_COUNT | extra_check_on::PROFILE_FUNCTION_SHARE => {
            profiles::observed(judged)
        }
        extra_check_on::LLM_BAD_ANSWER_PERCENT
        | extra_check_on::LLM_BAD_ANSWER_COUNT
        | extra_check_on::LLM_ANSWER_COUNT => telemetry::answers(judged),
        extra_check_on::EXCEPTION_COUNT
        | extra_check_on::NEW_EXCEPTION_COUNT
        | extra_check_on::REGRESSED_EXCEPTION_COUNT
        | extra_check_on::EXCEPTION_INCREASE_PERCENT
        | extra_check_on::SESSIONS_WITH_EXCEPTIONS_PERCENT
        | extra_check_on::SESSION_COUNT
        | extra_check_on::INSTALLS_WITH_EXCEPTIONS_PERCENT
        | extra_check_on::INSTALL_COUNT => telemetry::exceptions(judged),
        extra_check_on::DATABASE_IS_ONLINE => Some(database::is_online(judged)),
        extra_check_on::DATABASE_METRIC => Some(database::metric(judged)),
        extra_check_on::DATABASE_COLLECTION_ERROR => Some(database::collection_error(judged)),
        extra_check_on::NTP_IS_ONLINE
        | extra_check_on::NTP_IS_SYNCHRONIZED
        | extra_check_on::NTP_STRATUM
        | extra_check_on::NTP_CLOCK_OFFSET
        | extra_check_on::NTP_RESPONSE_TIME
        | extra_check_on::NTP_ROOT_DISPERSION => Some(time_server::observed(judged)),
        extra_check_on::CONNECTED_PROBES
        | extra_check_on::DISCONNECTED_PROBES
        | extra_check_on::PROBES_BEHIND => probes::observed(judged),
        _ if judged.monitor_type == monitor_type::NETWORK_DEVICE => device::observed(judged),
        _ => others::observed(judged),
    }
}

/// How the numbers of a filter are written, when what it reads has a unit of its own.
pub(crate) fn style_of(filter: &Map<String, Value>) -> NumberStyle<'static> {
    match filter.get("checkOn").and_then(Value::as_str) {
        Some(extra_check_on::DATABASE_METRIC) => database::style_of(filter),
        _ => NumberStyle::default(),
    }
}
