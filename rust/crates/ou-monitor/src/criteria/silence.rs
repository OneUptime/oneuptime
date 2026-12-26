//! Judges how long nothing came: no report of a server, no incoming request, no incoming email.
//!
//! Only the time in which OneUptime was receiving counts (`ReceivingSilence`, #2825, #14208).
//! While that cannot be read, nobody knows how long it was silent for OneUptime: the check is
//! unread, so it opens and resolves nothing, and the next one is judged (#17766).

use super::*;
use crate::receiving_coverage::ReceivingSilence;

const UNREAD: &str =
    "It could not be read when OneUptime itself was not receiving, so this silence \
     was not judged.";

fn unread_silence() -> CheckJudgement {
    CheckJudgement::unread(UNREAD.to_string())
}

/// What a monitor waits for, as a finding names it.
pub(super) struct Awaited {
    one: &'static str,
    many: &'static str,
    /// Where a check says when the last one came.
    came_at: &'static str,
}

pub(super) const REQUESTS: Awaited = Awaited {
    one: "Incoming request / heartbeat",
    many: "requests",
    came_at: "incomingRequestReceivedAt",
};
pub(super) const EMAILS: Awaited = Awaited {
    one: "Incoming email",
    many: "emails",
    came_at: "emailReceivedAt",
};

impl Awaited {
    /// Whether the last one came within the minutes that `filter` names.
    pub(super) async fn judge(
        &self,
        ctx: &AsyncJudgeContext<'_>,
        response: &Value,
        filter: &Map<String, Value>,
    ) -> CheckJudgement {
        let minutes = heartbeat_minutes(filter.get("value"));
        let received_at = date_at(response.get(self.came_at));
        let (Some(minutes), Some(received_at)) = (minutes, received_at) else {
            return None.into();
        };
        let checked_at = date_at(response.get("checkedAt")).unwrap_or(ctx.monitor.now);
        let coverage = ctx.receiving_coverage;
        let silence = ReceivingSilence::measure(coverage, received_at, checked_at, minutes).await;
        let Ok(silence) = silence else {
            return unread_silence();
        };
        let Self { one, many, .. } = self;
        let window = js_number(minutes);
        let last_received = ReceivingSilence::describe(&silence, "received", many);
        let receiving = silence.receiving_minutes as f64;
        let finding = match text_of(filter, "filterType") {
            filter_type::RECEIVED_IN_MINUTES if receiving <= minutes => Some(format!(
                "{one} received in {window} minutes. {last_received}"
            )),
            filter_type::NOT_RECEIVED_IN_MINUTES if receiving > minutes => Some(format!(
                "{one} not received in {window} minutes. {last_received}"
            )),
            _ => None,
        };
        finding.into()
    }
}

/// Whether a server reports. It may be silent for three minutes, or for as long as the window of
/// the filter.
pub(super) async fn judge_whether_server_reports(
    ctx: &AsyncJudgeContext<'_>,
    response: &Value,
    filter: &Map<String, Value>,
) -> CheckJudgement {
    let mut is_online = false;
    if let Some(received_at) = date_at(response.get("requestReceivedAt")) {
        let offline_minutes = Some(filter)
            .filter(|filter| is_judged_over_time(filter))
            .map(|filter| FilterWindow::of_filter(filter, ctx.monitor.monitor_type).minutes)
            .filter(|minutes| *minutes > 0.0)
            .unwrap_or(3.0);
        let checked_at = date_at(response.get("timeNow")).unwrap_or(ctx.monitor.now);
        let coverage = ctx.receiving_coverage;
        let silence =
            ReceivingSilence::measure(coverage, received_at, checked_at, offline_minutes).await;
        let Ok(silence) = silence else {
            return unread_silence();
        };
        is_online = (silence.receiving_minutes as f64) < offline_minutes;
    }
    let is_online = Value::Bool(is_online);
    let filter_type = text_of(filter, "filterType");
    compare_boolean(check_on::IS_ONLINE, Some(&is_online), filter_type).into()
}
