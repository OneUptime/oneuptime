//! What a provider reports of an SMS or a call it took: written on the message's log, counted
//! once, and told to the on-call page it was sent for (Node `Utils/ProviderReportWrite`, and the
//! status callbacks of `API/SMS.ts` and `API/Call.ts`).
//!
//! While the database fails, a report is answered with a 5xx, and its provider sends it again.
//! What the first could not write, the next one does. An SMSC says it once, on its session: what
//! it said is written again here (`StoreSmppReceipts`).

use std::future::Future;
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
    /// The same, in place of that the call was answered, as which it was counted.
    FromAnswered,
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

/// `overrules`: the call may have been reported as answered before, which was not so.
async fn move_call_log(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
    overrules: bool,
) -> Result<LogMoved, DbError> {
    let mut was = log.status.clone();
    for _ in 0..TRIES {
        let was_answered = overrules && was.as_deref() == Some("Success");
        if !was_answered && !is_call_status_before_outcome(was.as_deref()) {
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
            return Ok(if was_answered {
                LogMoved::FromAnswered
            } else {
                LogMoved::Now
            });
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
    if report.status == "Voicemail" {
        return take_machine_report(store, log, report).await;
    }
    take_end_of_call(store, log, report, false).await
}

/// Writes that a machine answered a call: voicemail, or a fax. To its provider such a call was
/// answered, and it may have reported so before. Nothing is written when the person answered the
/// page, for then they were on the line.
pub(super) async fn take_machine_report(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
) -> Result<(), DbError> {
    if is_page_answered(store, log).await? {
        return Ok(());
    }
    overrule_call_report(store, log, report).await
}

/// Writes how a call ended, also over a report that it was answered, which was not so.
pub(super) async fn overrule_call_report(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
) -> Result<(), DbError> {
    take_end_of_call(store, log, report, true).await
}

async fn is_page_answered(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
) -> Result<bool, DbError> {
    match log.user_on_call_log_timeline_id.as_deref() {
        Some(page) => store.is_on_call_timeline_answered(page).await,
        None => Ok(false),
    }
}

/// Takes Twilio's `report` that voicemail answered the call `call_id` and that its greeting is
/// over, which is when it records what is said. `leave_message` says it, and answers whether a
/// message was left, where that is known.
///
/// The log says first that voicemail answered. So a report that comes twice leaves one message,
/// and one that was left is never said to be missing because the database failed after it.
pub(super) async fn take_voicemail(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
    call_id: &str,
    leave_message: impl Future<Output = Option<bool>> + Send,
) -> Result<(), DbError> {
    if is_page_answered(store, log).await? {
        return Ok(());
    }
    let status = report.status;
    let said = match move_call_log(store, log, report, true).await? {
        LogMoved::No => return Ok(()),
        LogMoved::Now | LogMoved::FromAnswered => {
            let is_message_left = leave_message.await;
            let said = CallEnd::Voicemail { is_message_left }.line(Some(call_id));
            store
                .move_call_log_status(&log.id, Some(status), status, Some(&said), None)
                .await?;
            note_call_health(store, log, report).await;
            Some(said)
        }
        // The first time, the page may not have been told what the log says.
        LogMoved::Before => {
            let log = store.find_call_log_for_callback(&log.id).await?;
            let log = log.filter(|log| log.status.as_deref() == Some(status));
            log.and_then(|log| log.status_message)
        }
    };
    let page = log.user_on_call_log_timeline_id.as_deref();
    let end = CallEnd::of_log_status(status);
    let said = said.as_deref().or(report.message);
    tell_page(store, page, end.map(CallEnd::page_status), said).await
}

async fn take_end_of_call(
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
    overrules: bool,
) -> Result<(), DbError> {
    let end = CallEnd::of_log_status(report.status);
    let line = end.map(|end| end.line(None));
    let worded = &report.in_words(line.as_deref());
    let moved = move_call_log(store, log, worded, overrules).await?;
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
    }
    if matches!(moved, LogMoved::Now | LogMoved::FromAnswered) {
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
    use std::collections::VecDeque;
    use std::sync::Arc;

    use async_trait::async_trait;
    use chrono::Utc;
    use ou_runtime::testing::PrintedLog;
    use parking_lot::Mutex;
    use tokio::time::Instant;

    use super::super::alt_callbacks::StoreSmppReceipts;
    use super::super::stores::{
        NewCallLog, NewSmsLog, NewWorkspaceLog, ProjectCallSmsConfigRecord, UserContactRecord,
        UserPushDeviceRecord,
    };
    use super::*;
    use crate::delivery_health::DeliveryFailureKind;
    use crate::smpp_session::{SmppDeliveryReceipt, SmppReceipts};

    const FROM: &str = "+14155550100";
    const TO: &str = "+447700900100";

    /// One message's log, and what was written of its reports.
    #[derive(Debug)]
    struct OneMessage {
        status: Mutex<String>,
        words: Mutex<Option<String>>,
        /// Whether its page was answered.
        is_answered: bool,
        /// How often the log can still be written.
        writes_left: Mutex<usize>,
        /// Whether another report writes the log first, each time it is read.
        is_always_overtaken: bool,
        /// What is answered first to whoever looks for the SMS by the ID its provider gave it.
        before_found: Mutex<VecDeque<Result<Option<SmsLogCallbackRecord>, DbError>>>,
        health: Mutex<Vec<ServerDeliveryReport>>,
        told: Mutex<Vec<String>>,
    }

    impl OneMessage {
        fn of(status: &str) -> Self {
            Self {
                status: Mutex::new(status.to_owned()),
                words: Mutex::default(),
                is_answered: false,
                writes_left: Mutex::new(usize::MAX),
                is_always_overtaken: false,
                before_found: Mutex::default(),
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
                status_message: self.words.lock().clone(),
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
        async fn find_sms_log_by_provider_message_id(
            &self,
            _: &str,
        ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
            let first = self.before_found.lock().pop_front();
            first.unwrap_or_else(|| Ok(Some(self.sms())))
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
            words: Option<&str>,
            _: Option<&str>,
        ) -> Result<bool, DbError> {
            let mut left = self.writes_left.lock();
            let after = left.checked_sub(1);
            *left = after.ok_or_else(|| DbError::Database("the disk is full".to_owned()))?;
            let is_so = self.moves(from, status);
            if is_so {
                *self.words.lock() = words.map(str::to_owned);
            }
            Ok(is_so)
        }
        async fn is_on_call_timeline_answered(&self, _: &str) -> Result<bool, DbError> {
            Ok(self.is_answered)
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

    /// An SMSC says once what became of an SMS. That is written once the database is back, for some
    /// minutes, and once the SMS's log has its ID. What it says of an SMS of somebody else's is
    /// passed over. The server's log tells the two apart (#17770).
    #[tokio::test(start_paused = true)]
    async fn what_an_smsc_said_is_written_once_the_database_is_back() {
        let again = "could not be written down. It is tried again.";
        let given_up = "could not be written down, and is given up.";
        for (away, unknown, status, lasted, logged) in [
            (0, 0, "Undelivered", 0, vec![]),
            (1, 0, "Undelivered", 1, vec![again]),
            (6, 0, "Undelivered", 506, vec![again; 6]),
            (
                9,
                0,
                "Sent",
                1_106,
                [vec![again; 8], vec![given_up]].concat(),
            ),
            (0, 1, "Undelivered", 1, vec![]),
            (1, 2, "Undelivered", 7, vec![again]),
            (0, 3, "Sent", 6, vec![]),
        ] {
            let what = format!("away {away} times, then unknown {unknown} times");
            let refused = || Err(DbError::Database("the connection was refused".to_owned()));
            let before = std::iter::repeat_with(refused).take(away);
            let before = before.chain(std::iter::repeat_with(|| Ok(None)).take(unknown));
            let message = Arc::new(OneMessage {
                before_found: Mutex::new(before.collect()),
                ..OneMessage::of("Sent")
            });
            let printed = PrintedLog::default();
            let listens = printed.listen(None);
            let started = Instant::now();
            StoreSmppReceipts::new(message.clone())
                .receipt(
                    SmppDeliveryReceipt {
                        message_id: "of-the-smsc".to_owned(),
                        stat: "UNDELIV".to_owned(),
                        status: "Undelivered",
                        err: Some("034".to_owned()),
                        is_final: true,
                        raw_text: String::new(),
                    },
                    DeliveryConfig::Server,
                )
                .await;
            drop(listens);

            assert_eq!(*message.status.lock(), status, "{what}");
            let told = message.told.lock().clone();
            let expected = if status == "Sent" {
                vec![]
            } else {
                vec!["page-1: Error, SMPP delivery receipt: UNDELIV (err: 034). Message ID: of-the-smsc"]
            };
            assert_eq!(told, expected, "{what}");
            assert_eq!(started.elapsed().as_secs(), lasted, "{what}");
            let lines = printed.lines();
            assert_eq!(lines.len(), logged.len(), "{what}: {lines:?}");
            for (line, words) in lines.iter().zip(logged) {
                assert!(line.contains(words), "{what}: {line}");
            }
        }
    }

    /// Telnyx, Plivo and a gateway say that a call was answered, and then by whom. A person who
    /// answered the page was on the line, whatever its provider heard.
    #[tokio::test]
    async fn that_a_machine_answered_is_said_also_after_the_call_was_reported_answered(
    ) -> Result<(), DbError> {
        let voicemail = "The call was not answered: it went to voicemail.";
        for (is_answered, before, after, told) in [
            (false, "Calling", "Voicemail", Some(voicemail)),
            (false, "Success", "Voicemail", Some(voicemail)),
            (false, "Voicemail", "Voicemail", Some(voicemail)),
            (true, "Calling", "Calling", None),
            (true, "Success", "Success", None),
        ] {
            let message = OneMessage {
                is_answered,
                ..OneMessage::of(before)
            };
            let provider = DeliveryProvider::Telnyx;
            let report = ProviderReport::new("Voicemail", provider, DeliveryConfig::Server);
            take_call_report(&message, &message.call(), &report).await?;
            let what = format!("{before}, answered: {is_answered}");
            assert_eq!(*message.status.lock(), after, "{what}");
            let told = told.map(|told| format!("page-1: Not Answered, {told}"));
            let told: Vec<_> = told.into_iter().collect();
            assert_eq!(*message.told.lock(), told, "{what}");
            let is_new = before != after;
            assert_eq!(message.health.lock().len(), usize::from(is_new), "{what}");
        }

        // One that rang out before was answered by nobody.
        let message = OneMessage::of("Missed Call");
        let report = ProviderReport::new(
            "Voicemail",
            DeliveryProvider::Plivo,
            DeliveryConfig::Project,
        );
        take_call_report(&message, &message.call(), &report).await?;
        assert_eq!(*message.status.lock(), "Missed Call");
        Ok(())
    }

    /// Twilio's report of a call that voicemail answered, whose message is `left`, or is not
    /// known to be: how often that was asked for.
    async fn voicemail_answers(message: &OneMessage, left: Option<bool>) -> (usize, bool) {
        let asked = Mutex::new(0);
        let leave = async {
            *asked.lock() += 1;
            left
        };
        let words = "The call was not answered: it went to voicemail.";
        let report = ProviderReport {
            message: Some(words),
            ..ProviderReport::new(
                "Voicemail",
                DeliveryProvider::Twilio,
                DeliveryConfig::Server,
            )
        };
        let log = message.call();
        let taken = take_voicemail(message, &log, &report, "CA1", leave).await;
        let asked = *asked.lock();
        (asked, taken.is_ok())
    }

    #[tokio::test]
    async fn the_log_and_the_page_say_whether_voicemail_was_left_a_message() {
        for (left, ending) in [
            (Some(true), ", and a message was left."),
            (Some(false), ", and no message was left."),
            // Twilio did not answer, so nobody knows.
            (None, "."),
        ] {
            for before in ["Calling", "Success"] {
                let message = OneMessage::of(before);
                // Twilio sends a report again that it got no answer to.
                for asked in [1, 0] {
                    assert_eq!(voicemail_answers(&message, left).await, (asked, true));
                }
                let said = format!(
                    "Call ID: CA1. The call was not answered: it went to voicemail{ending}"
                );
                assert_eq!(*message.status.lock(), "Voicemail");
                assert_eq!(message.words.lock().as_deref(), Some(said.as_str()));
                let told = format!("page-1: Not Answered, {said}");
                assert_eq!(*message.told.lock(), vec![told; 2]);
                assert_eq!(message.health.lock().len(), 1);
            }
        }

        // Nothing is said over a call that somebody is on, or that nobody answered.
        let is_answered = OneMessage {
            is_answered: true,
            ..OneMessage::of("Calling")
        };
        for (message, status) in [
            (is_answered, "Calling"),
            (OneMessage::of("Missed Call"), "Missed Call"),
        ] {
            assert_eq!(voicemail_answers(&message, Some(true)).await, (0, true));
            assert_eq!(*message.status.lock(), status);
        }
    }

    /// Before the log says that voicemail answered no message is left, and once it does no second.
    #[tokio::test]
    async fn voicemail_is_left_one_message_also_when_the_database_fails() {
        let message = OneMessage {
            writes_left: Mutex::new(0),
            ..OneMessage::of("Calling")
        };
        assert_eq!(
            voicemail_answers(&message, Some(true)).await,
            (0, false),
            "nothing written"
        );
        *message.writes_left.lock() = 1;
        assert_eq!(
            voicemail_answers(&message, Some(true)).await,
            (1, false),
            "not whether it was left"
        );
        assert_eq!(*message.told.lock(), Vec::<String>::new());

        // It is not said that none was left.
        *message.writes_left.lock() = usize::MAX;
        assert_eq!(voicemail_answers(&message, Some(true)).await, (0, true));
        let said = "The call was not answered: it went to voicemail.";
        assert_eq!(message.words.lock().as_deref(), Some(said));
        let told = format!("page-1: Not Answered, {said}");
        assert_eq!(*message.told.lock(), [told]);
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
