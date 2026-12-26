//! What a provider reports of an SMS or a call it took: written on the message's log, counted
//! once, and told to the on-call page it was sent for (Node `Utils/ProviderReportWrite`, and the
//! status callbacks of `API/SMS.ts` and `API/Call.ts`).
//!
//! While the database fails, a report is answered with a 5xx, and its provider sends it again.
//! What the first could not write, the next one does.

use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider, DeliveryStatus};
use serde_json::json;

use super::alt_callbacks::is_call_status_before_outcome;
use super::stores::{CallLogCallbackRecord, NotificationDataStore, SmsLogCallbackRecord};
use super::{answers, constant_time_str_eq, json_error, NotificationRouterState};
use crate::delivery_health::ServerDeliveryReport;
use crate::delivery_reports::{
    count_call_report, count_sms_report, count_twilio_call_report, sms_delivery_status,
    twilio_reason, ReportedMessage,
};
use crate::server_delivery_reports::PhoneReport;
use crate::voice_sms::{delivery_status_line, CallEnd};

/// How often a report is written while others change the log under it.
const TRIES: usize = 3;

/// What a provider reports of an SMS or a call.
#[derive(Debug)]
pub(super) struct ProviderReport<'a> {
    /// The status the message's log gets.
    pub(super) status: &'a str,
    /// How it went, in words for the log and the page.
    pub(super) message: Option<&'a str>,
    /// Why it did not arrive, where `message` says which message it was as well.
    pub(super) why: Option<&'a str>,
    pub(super) error_code: Option<&'a str>,
    /// The numbers it went from and to, where the provider names them. The log does too.
    pub(super) from: Option<&'a str>,
    pub(super) to: Option<&'a str>,
    /// How long an answered call lasted, as Twilio says.
    pub(super) lasted: Option<Duration>,
    pub(super) provider: DeliveryProvider,
    /// Whose account the message went out on.
    pub(super) config: DeliveryConfig,
}

impl<'a> ProviderReport<'a> {
    pub(super) fn new(status: &'a str, provider: DeliveryProvider, config: DeliveryConfig) -> Self {
        Self {
            status,
            message: None,
            why: None,
            error_code: None,
            from: None,
            to: None,
            lasted: None,
            provider,
            config,
        }
    }

    /// The same with `words`, when its provider gave none.
    fn in_words<'b>(&'b self, words: Option<&'b str>) -> ProviderReport<'b> {
        let said = self.message.filter(|said| !said.trim().is_empty());
        ProviderReport {
            message: said.or(words),
            ..*self
        }
    }

    /// The message as it is counted, for OneUptime Health > Delivery.
    fn counted(
        &self,
        project_id: Option<&'a str>,
        page: Option<&str>,
        written_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> ReportedMessage<'a> {
        ReportedMessage {
            provider: self.provider,
            config: self.config,
            is_on_call_page: page.is_some(),
            project_id,
            written_at,
        }
    }

    /// What it says to the server's health, of a message whose log names the numbers `logged`.
    fn for_health<'b>(&'b self, logged: (Option<&'b str>, Option<&'b str>)) -> PhoneReport<'b> {
        PhoneReport {
            provider: self.provider,
            from: self.from.or(logged.0),
            to: self.to.or(logged.1),
            error_code: self.error_code,
            said: self.why.or(self.message),
        }
    }
}

/// The answer to a report that was taken, or that nobody is to send again.
pub(super) fn taken() -> Response {
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// The answer to a report that could not be taken: its provider is to send it again.
pub(super) fn not_taken(headers: &HeaderMap, error: &DbError) -> Response {
    tracing::error!(%error, "What a provider reported of a message could not be written down; it is asked to report it again.");
    answers::unexplained_answer(&answers::request_id(headers))
}

/// The SMS that a report is about whose address has `log_id` and `token`, and where its log is.
/// `Err` is the answer to a report that cannot be written on one.
pub(super) async fn reported_sms<'a>(
    state: &'a NotificationRouterState,
    headers: &HeaderMap,
    log_id: &str,
    token: &str,
) -> Result<(&'a dyn NotificationDataStore, SmsLogCallbackRecord), Response> {
    let store = store_of(state)?;
    let log = found(headers, store.find_sms_log_for_callback(log_id).await)?;
    check_token(log.status_callback_token.as_deref(), token)?;
    Ok((store, log))
}

/// The same for a call.
pub(super) async fn reported_call<'a>(
    state: &'a NotificationRouterState,
    headers: &HeaderMap,
    log_id: &str,
    token: &str,
) -> Result<(&'a dyn NotificationDataStore, CallLogCallbackRecord), Response> {
    let store = store_of(state)?;
    let log = found(headers, store.find_call_log_for_callback(log_id).await)?;
    check_token(log.status_callback_token.as_deref(), token)?;
    Ok((store, log))
}

fn store_of(state: &NotificationRouterState) -> Result<&dyn NotificationDataStore, Response> {
    let store = state.data_store.as_deref();
    store.ok_or_else(|| json_error(StatusCode::FORBIDDEN, "log store not configured"))
}

fn found<Log>(headers: &HeaderMap, log: Result<Option<Log>, DbError>) -> Result<Log, Response> {
    let log = log.map_err(|error| not_taken(headers, &error))?;
    // Forged, or its log was deleted as it was old: sent again, it would not be there either.
    log.ok_or_else(taken)
}

fn check_token(kept: Option<&str>, given: &str) -> Result<(), Response> {
    if kept.is_some_and(|kept| constant_time_str_eq(kept, given)) {
        Ok(())
    } else {
        Err(json_error(StatusCode::FORBIDDEN, "invalid callback token"))
    }
}

/// What a report did to the log of its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogMoved {
    /// It says now what was reported.
    Now,
    /// It said how the message ended before: the report came again, or after another.
    Before,
    /// It says more than the report, or is gone.
    No,
}

async fn move_sms_log(
    store: &dyn NotificationDataStore,
    log: &SmsLogCallbackRecord,
    report: &ProviderReport<'_>,
) -> Result<LogMoved, DbError> {
    let mut was = log.status.clone();
    for _ in 0..TRIES {
        let has_ended = sms_delivery_status(was.as_deref()).is_some();
        if has_ended && sms_delivery_status(Some(report.status)).is_none() {
            return Ok(LogMoved::No);
        }
        let write = store.move_sms_log_status(
            &log.id,
            was.as_deref(),
            report.status,
            report.message,
            report.error_code,
        );
        if write.await? {
            return Ok(if has_ended {
                LogMoved::Before
            } else {
                LogMoved::Now
            });
        }
        // Another report was faster.
        let Some(latest) = store.find_sms_log_for_callback(&log.id).await? else {
            return Ok(LogMoved::No);
        };
        was = latest.status;
    }
    tracing::warn!(sms_log_id = %log.id, "What was reported of an SMS could not be written: its log kept changing.");
    Ok(LogMoved::Before)
}

async fn move_call_log(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
) -> Result<LogMoved, DbError> {
    let mut was = log.status.clone();
    for _ in 0..TRIES {
        if !is_call_status_before_outcome(was.as_deref()) {
            return Ok(if was.as_deref() == Some(report.status) {
                LogMoved::Before
            } else {
                LogMoved::No
            });
        }
        let write = store.move_call_log_status(
            &log.id,
            was.as_deref(),
            report.status,
            report.message,
            report.error_code,
        );
        if write.await? {
            return Ok(LogMoved::Now);
        }
        // Another report was faster.
        let Some(latest) = store.find_call_log_for_callback(&log.id).await? else {
            return Ok(LogMoved::No);
        };
        was = latest.status;
    }
    tracing::warn!(call_log_id = %log.id, "What was reported of a call could not be written: its log kept changing.");
    Ok(LogMoved::Before)
}

/// Writes what is reported of an SMS, unless its log says more. A report that comes again is not
/// counted again. Only one of how the SMS ended is told to its page: one that is on its way is
/// sent, which the page says.
pub(super) async fn take_sms_report(
    store: &dyn NotificationDataStore,
    log: &SmsLogCallbackRecord,
    report: &ProviderReport<'_>,
) -> Result<(), DbError> {
    let ended = sms_delivery_status(Some(report.status));
    let line = ended.map(|_| delivery_status_line(report.status, None, report.error_code));
    let worded = &report.in_words(line.as_deref());
    let moved = move_sms_log(store, log, worded).await?;
    if moved == LogMoved::No {
        return Ok(());
    }
    let page = log.user_on_call_log_timeline_id.as_deref();
    if moved == LogMoved::Now {
        let reason = match report.provider {
            DeliveryProvider::Twilio => twilio_reason(report.error_code),
            _ => None,
        };
        let message = report.counted(log.project_id.as_deref(), page, log.created_at);
        count_sms_report(report.status, message, reason);
        if let Some(ended) = ended {
            let numbers = (log.from_number.as_deref(), log.to_number.as_deref());
            let is_delivered = ended == DeliveryStatus::Delivered;
            let health = report.for_health(numbers).of_sms(is_delivered);
            note_server_health(store, report.config, &health).await;
        }
    }
    let status = ended.map(|ended| match ended {
        DeliveryStatus::Delivered => "Sent",
        _ => "Error",
    });
    tell_page(store, page, status, worded.message).await
}

/// Writes how a call is reported to have ended, unless it ended another way before. A report that
/// comes again is not counted again. Its page is told as well: one that was answered stays sent
/// until its person presses a key.
pub(super) async fn take_call_report(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
) -> Result<(), DbError> {
    let end = CallEnd::of_log_status(report.status);
    let line = end.map(|end| end.line(None));
    let worded = &report.in_words(line.as_deref());
    let moved = move_call_log(store, log, worded).await?;
    if moved == LogMoved::No {
        return Ok(());
    }
    let page = log.user_on_call_log_timeline_id.as_deref();
    if moved == LogMoved::Now {
        let message = report.counted(log.project_id.as_deref(), page, log.created_at);
        match report.provider {
            // The end of the call, which Twilio reports too, counts it.
            DeliveryProvider::Twilio if report.status == "Voicemail" => {}
            DeliveryProvider::Twilio => {
                count_twilio_call_report(report.status, message, report.lasted);
            }
            _ => count_call_report(report.status, message),
        }
        note_call_health(store, log, report).await;
    }
    tell_page(store, page, end.map(CallEnd::page_status), worded.message).await
}

/// Counts a call that a machine answered, as Twilio reports its end.
pub(super) fn count_voicemail(log: &CallLogCallbackRecord, report: &ProviderReport<'_>) {
    let page = log.user_on_call_log_timeline_id.as_deref();
    let message = report.counted(log.project_id.as_deref(), page, log.created_at);
    count_twilio_call_report("Voicemail", message, report.lasted);
}

/// Writes how a call ended over what was reported of it before, which was not so: it counted as
/// answered, and is not counted again.
pub(super) async fn overrule_call_report(
    store: &dyn NotificationDataStore,
    call_log_id: &str,
    report: &ProviderReport<'_>,
) -> Result<(), DbError> {
    let Some(log) = store.find_call_log_for_callback(call_log_id).await? else {
        return Ok(());
    };
    let was = log.status.as_deref();
    if is_call_status_before_outcome(was) || was == Some(report.status) {
        return take_call_report(store, &log, report).await;
    }
    let end = CallEnd::of_log_status(report.status);
    let line = end.map(|end| end.line(None));
    let worded = &report.in_words(line.as_deref());
    let write = store.move_call_log_status(
        &log.id,
        was,
        report.status,
        worded.message,
        report.error_code,
    );
    if write.await? {
        note_call_health(store, &log, report).await;
    }
    let page = log.user_on_call_log_timeline_id.as_deref();
    tell_page(store, page, end.map(CallEnd::page_status), worded.message).await
}

/// Tells an on-call page how the message it was sent as went, where that says something of it.
async fn tell_page(
    store: &dyn NotificationDataStore,
    page: Option<&str>,
    status: Option<&str>,
    message: Option<&str>,
) -> Result<(), DbError> {
    if let Some(((page, status), message)) = page.zip(status).zip(message) {
        store
            .record_on_call_timeline_provider_report(page, status, message)
            .await?;
    }
    Ok(())
}

async fn note_call_health(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
) {
    let Some(end) = CallEnd::of_log_status(report.status) else {
        return;
    };
    let numbers = (log.from_number.as_deref(), log.to_number.as_deref());
    let is_connected = end != CallEnd::NotConnected;
    let health = report.for_health(numbers).of_call(is_connected);
    note_server_health(store, report.config, &health).await;
}

/// Writes whether the messages of the server's own account arrive. What a project's account says
/// is about the project's.
pub(super) async fn note_server_health(
    store: &dyn NotificationDataStore,
    config: DeliveryConfig,
    report: &ServerDeliveryReport,
) {
    if config != DeliveryConfig::Server {
        return;
    }
    if let Err(error) = store.record_server_delivery(report).await {
        tracing::warn!(%error, "What a provider reported could not be noted for the server.");
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use chrono::Utc;
    use parking_lot::Mutex;

    use super::super::stores::{
        NewCallLog, NewSmsLog, NewWorkspaceLog, ProjectCallSmsConfigRecord, UserContactRecord,
        UserPushDeviceRecord,
    };
    use super::*;
    use crate::delivery_health::DeliveryFailureKind;

    const FROM: &str = "+14155550100";
    const TO: &str = "+447700900100";

    /// One message's log, and what was written of its reports.
    #[derive(Debug)]
    struct OneMessage {
        status: Mutex<String>,
        /// Whether another report writes the log first, each time it is read.
        is_always_overtaken: bool,
        health: Mutex<Vec<ServerDeliveryReport>>,
        told: Mutex<Vec<String>>,
    }

    impl OneMessage {
        fn of(status: &str) -> Self {
            Self {
                status: Mutex::new(status.to_owned()),
                is_always_overtaken: false,
                health: Mutex::default(),
                told: Mutex::default(),
            }
        }

        fn moves(&self, from: Option<&str>, status: &str) -> bool {
            let mut now = self.status.lock();
            let is_so = !self.is_always_overtaken && from == Some(now.as_str());
            if is_so {
                status.clone_into(&mut now);
            }
            is_so
        }

        fn sms(&self) -> SmsLogCallbackRecord {
            SmsLogCallbackRecord {
                id: "sms-1".to_owned(),
                project_id: Some("project-1".to_owned()),
                status: Some(self.status.lock().clone()),
                status_callback_token: Some("token".to_owned()),
                user_on_call_log_timeline_id: Some("page-1".to_owned()),
                from_number: Some(FROM.to_owned()),
                to_number: Some(TO.to_owned()),
                created_at: Some(Utc::now()),
            }
        }

        fn call(&self) -> CallLogCallbackRecord {
            let log = self.sms();
            CallLogCallbackRecord {
                id: "call-1".to_owned(),
                project_id: log.project_id,
                provider_type: Some("Telnyx".to_owned()),
                status: log.status,
                status_callback_token: log.status_callback_token,
                user_on_call_log_timeline_id: log.user_on_call_log_timeline_id,
                from_number: log.from_number,
                to_number: log.to_number,
                created_at: log.created_at,
            }
        }
    }

    #[async_trait]
    impl NotificationDataStore for OneMessage {
        async fn find_sms_log_for_callback(
            &self,
            _: &str,
        ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
            Ok(Some(self.sms()))
        }
        async fn find_call_log_for_callback(
            &self,
            _: &str,
        ) -> Result<Option<CallLogCallbackRecord>, DbError> {
            Ok(Some(self.call()))
        }
        async fn move_sms_log_status(
            &self,
            _: &str,
            from: Option<&str>,
            status: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<bool, DbError> {
            Ok(self.moves(from, status))
        }
        async fn move_call_log_status(
            &self,
            _: &str,
            from: Option<&str>,
            status: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<bool, DbError> {
            Ok(self.moves(from, status))
        }
        async fn record_on_call_timeline_provider_report(
            &self,
            page: &str,
            status: &str,
            message: &str,
        ) -> Result<bool, DbError> {
            self.told
                .lock()
                .push(format!("{page}: {status}, {message}"));
            Ok(true)
        }
        async fn record_server_delivery(
            &self,
            report: &ServerDeliveryReport,
        ) -> Result<(), DbError> {
            self.health.lock().push(report.clone());
            Ok(())
        }

        // What no report asks for.
        async fn find_call_sms_config(
            &self,
            _: &str,
        ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
            Ok(None)
        }
        async fn list_project_twilio_auth_tokens(&self, _: &str) -> Result<Vec<String>, DbError> {
            Ok(Vec::new())
        }
        async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
            Ok(String::new())
        }
        async fn update_sms_log_status(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            Ok(())
        }
        async fn create_call_log(&self, _: &NewCallLog) -> Result<String, DbError> {
            Ok(String::new())
        }
        async fn update_call_log_status(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            Ok(())
        }
        async fn create_workspace_log(&self, _: &NewWorkspaceLog) -> Result<String, DbError> {
            Ok(String::new())
        }
        async fn find_user_contact(&self, _: &str) -> Result<Option<UserContactRecord>, DbError> {
            Ok(None)
        }
        async fn list_user_push_devices(
            &self,
            _: &str,
        ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
            Ok(Vec::new())
        }
    }

    /// The same report twice, both times by the log as it was before the first: what a server
    /// does that read the log before another wrote it.
    async fn report_twice(
        message: &OneMessage,
        is_call: bool,
        report: &ProviderReport<'_>,
    ) -> Result<(), DbError> {
        let (sms, call) = (message.sms(), message.call());
        for _ in 0..2 {
            if is_call {
                take_call_report(message, &call, report).await?;
            } else {
                take_sms_report(message, &sms, report).await?;
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_report_that_comes_twice_says_once_how_the_server_does() -> Result<(), DbError> {
        use DeliveryConfig::{Project, Server};

        for (is_call, config, status, why, health, told) in [
            (
                false,
                Project,
                "Failed",
                Some("carrier rejected"),
                0,
                "Error, carrier rejected",
            ),
            (
                false,
                Server,
                "Delivered",
                None,
                1,
                "Sent, Delivery status: Delivered.",
            ),
            (
                false,
                Server,
                "Failed",
                Some("carrier rejected"),
                1,
                "Error, carrier rejected",
            ),
            (
                true,
                Project,
                "Error",
                Some("network error"),
                0,
                "Error, network error",
            ),
            (
                true,
                Server,
                "Success",
                None,
                1,
                "Sent, The call was answered.",
            ),
            (
                true,
                Server,
                "Error",
                Some("network error"),
                1,
                "Error, network error",
            ),
        ] {
            let what = format!("call: {is_call}, {config:?}, {status}");
            let message = OneMessage::of(if is_call { "Calling" } else { "Sent" });
            let report = ProviderReport {
                message: why,
                error_code: why.map(|_| "503"),
                ..ProviderReport::new(status, DeliveryProvider::Plivo, config)
            };
            report_twice(&message, is_call, &report).await?;
            assert_eq!(*message.status.lock(), status, "{what}");
            assert_eq!(message.health.lock().len(), health, "{what}");
            // The page is told each time: the first may not have got as far as the page.
            let line = format!("page-1: {told}");
            assert_eq!(*message.told.lock(), vec![line; 2], "{what}");
        }
        Ok(())
    }

    /// Why a message did not arrive is said without its own ID, so that the next one that does not
    /// for the same reason says the same.
    #[tokio::test]
    async fn the_server_is_told_why_and_by_the_numbers_of_the_log() -> Result<(), DbError> {
        let plivo = DeliveryProvider::Plivo;
        for (is_call, status, provider, why, code, from, told) in [
            (
                false,
                "Undelivered",
                DeliveryProvider::Twilio,
                None,
                Some("30034"),
                Some("+14155550199"),
                Some((
                    DeliveryFailureKind::Sender,
                    "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
                )),
            ),
            (
                false,
                "Failed",
                DeliveryProvider::Smpp,
                Some("SMPP delivery receipt: REJECTD"),
                None,
                None,
                Some((
                    DeliveryFailureKind::Unclear,
                    "SMPP delivery receipt: REJECTD",
                )),
            ),
            (false, "Delivered", plivo, None, None, None, None),
            (
                true,
                "Error",
                plivo,
                None,
                Some("4010"),
                None,
                Some((
                    DeliveryFailureKind::Unclear,
                    "The call could not be connected (error 4010).",
                )),
            ),
            (true, "Busy", plivo, None, None, None, None),
            (true, "Voicemail", plivo, None, None, None, None),
        ] {
            let what = format!("{provider:?}, {status}");
            let message = OneMessage::of(if is_call { "Calling" } else { "Sent" });
            let words = format!("{}. Message ID: 1", why.unwrap_or_default());
            let report = ProviderReport {
                message: why.map(|_| words.as_str()),
                why,
                error_code: code,
                from,
                ..ProviderReport::new(status, provider, DeliveryConfig::Server)
            };
            if is_call {
                take_call_report(&message, &message.call(), &report).await?;
            } else {
                take_sms_report(&message, &message.sms(), &report).await?;
            }
            let health = message.health.lock();
            assert_eq!(health.len(), 1, "{what}");
            for report in health.iter() {
                let failure = report.failure.as_ref();
                let failure = failure.map(|(kind, why)| (*kind, why.as_str()));
                assert_eq!(failure, told, "{what}");
                assert_eq!(report.path.as_deref(), from.or(Some(FROM)), "{what}");
                assert_eq!(report.recipient.as_deref(), Some(TO), "{what}");
            }
        }
        Ok(())
    }

    /// Whatever the provider: its status alone says it in words that the Dashboard says in the
    /// reader's language. One that is on its way has nothing to say to its page.
    #[tokio::test]
    async fn a_page_is_told_how_its_message_ended_also_without_words() -> Result<(), DbError> {
        for (is_call, status, told) in [
            (false, "Sending", None),
            (false, "Sent", None),
            (false, "Undelivered", Some("Error, Delivery status: Undelivered.")),
            (true, "Calling", None),
            (true, "Missed Call", Some("Not Answered, The call was not answered: it rang out.")),
            (
                true,
                "Busy",
                Some("Not Answered, The call was not answered: the line was busy, or the call was declined."),
            ),
            (
                true,
                "Voicemail",
                Some("Not Answered, The call was not answered: it went to voicemail."),
            ),
            (true, "Error", Some("Error, The call could not be connected.")),
        ] {
            let message = OneMessage::of(if is_call { "Calling" } else { "Sending" });
            let telnyx = DeliveryProvider::Telnyx;
            let report = ProviderReport {
                message: Some(" "),
                ..ProviderReport::new(status, telnyx, DeliveryConfig::Server)
            };
            if is_call {
                take_call_report(&message, &message.call(), &report).await?;
            } else {
                take_sms_report(&message, &message.sms(), &report).await?;
            }
            assert_eq!(*message.status.lock(), status);
            let told: Vec<String> = told.iter().map(|told| format!("page-1: {told}")).collect();
            assert_eq!(*message.told.lock(), told, "{status}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_late_report_changes_nothing_of_a_message_that_ended() -> Result<(), DbError> {
        for (is_call, ended, late) in [
            (false, "Delivered", "Sent"),
            (true, "Success", "Error"),
            (true, "Voicemail", "Success"),
        ] {
            let message = OneMessage::of(ended);
            let report = ProviderReport::new(late, DeliveryProvider::Plivo, DeliveryConfig::Server);
            report_twice(&message, is_call, &report).await?;
            assert_eq!(*message.status.lock(), ended);
            assert!(message.health.lock().is_empty() && message.told.lock().is_empty());
        }
        Ok(())
    }

    /// Reports that keep writing over one another do not keep a report from its page.
    #[tokio::test]
    async fn a_page_is_told_also_when_the_log_keeps_changing() -> Result<(), DbError> {
        for is_call in [false, true] {
            let message = OneMessage {
                is_always_overtaken: true,
                ..OneMessage::of(if is_call { "Calling" } else { "Sent" })
            };
            let status = if is_call { "Busy" } else { "Undelivered" };
            let report =
                ProviderReport::new(status, DeliveryProvider::Plivo, DeliveryConfig::Server);
            report_twice(&message, is_call, &report).await?;
            assert_eq!(message.told.lock().len(), 2, "call: {is_call}");
            assert!(message.health.lock().is_empty(), "call: {is_call}");
        }
        Ok(())
    }
}
