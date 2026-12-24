//! Judges how long nothing came: no report of a server, no incoming request, no incoming email.
//!
//! Only the time in which OneUptime was receiving counts (`ReceivingSilence`, #2825, #14208).
//! While that cannot be read, nobody knows how long it was silent for OneUptime: the check is
//! unread, so it opens and resolves nothing, and the next one is judged (#17766). So it is after an
//! outage of OneUptime, until whoever reports had the time to come back (#18698).

use super::*;
use crate::receiving_coverage::{ComesBack, ReceivingSilence};

const UNREAD: &str =
    "It could not be read when OneUptime itself was not receiving, so this silence \
     was not judged.";
const MAY_STILL_COME: &str =
    "OneUptime itself was not receiving until a short while ago, and the next report may still \
     come, so this silence was not judged.";

fn not_judged(why: &str) -> CheckJudgement {
    CheckJudgement::unread(why.to_string())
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
    one: "Email",
    many: "email",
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
        let silence = ReceivingSilence::measure(
            ctx.receiving_coverage,
            received_at,
            checked_at,
            minutes,
            ComesBack::AtItsOwnTimes,
        );
        let Ok(silence) = silence.await else {
            return not_judged(UNREAD);
        };
        let Some(is_silent) = silence.is_silent(|receiving| receiving as f64 > minutes) else {
            return not_judged(MAY_STILL_COME);
        };
        let Self { one, many, .. } = self;
        let window = js_number(minutes);
        let last_received = ReceivingSilence::describe(&silence, "received", many);
        let finding = match text_of(filter, "filterType") {
            filter_type::RECEIVED_IN_MINUTES if !is_silent => Some(format!(
                "{one} received in {window} minutes. {last_received}"
            )),
            filter_type::NOT_RECEIVED_IN_MINUTES if is_silent => Some(format!(
                "{one} not received in {window} minutes. {last_received}"
            )),
            _ => None,
        };
        finding.map(EvaluationText::from).into()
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
        let agent_release = response.get("agentVersion").and_then(Value::as_str);
        let silence = ReceivingSilence::measure(
            ctx.receiving_coverage,
            received_at,
            checked_at,
            offline_minutes,
            ComesBack::of_release(agent_release),
        );
        let Ok(silence) = silence.await else {
            return not_judged(UNREAD);
        };
        let is_too_long = |receiving: i64| receiving as f64 >= offline_minutes;
        let Some(is_silent) = silence.is_silent(is_too_long) else {
            return not_judged(MAY_STILL_COME);
        };
        is_online = !is_silent;
    }
    let is_online = Value::Bool(is_online);
    let filter_type = text_of(filter, "filterType");
    compare_boolean(check_on::IS_ONLINE, Some(&is_online), filter_type).into()
}
