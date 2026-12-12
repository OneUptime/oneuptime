//! Whether Meta is asked to send a WhatsApp status again (`503`) when no log has its
//! message's id yet, as Node's `App/FeatureSet/Notification/API/WhatsApp.ts` decides:
//! the status happened at most 10 minutes ago (`isRecentStatus`) and a message is on
//! its way to Meta, sent less than 5 minutes ago and not answered yet
//! (`isSendOnItsWay`).

use http::StatusCode;
use ou_notifications::messaging_push::{
    WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS, WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS,
};
use ou_notifications::{whatsapp_unknown_id_http_status, WhatsAppSending, WhatsAppSendsOnTheirWay};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_status_up_to_ten_minutes_old_is_asked_for_again_while_a_send_is_on_its_way() {
    for age in [0, 299, 300, 301, 599, 600] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, WhatsAppSending::OnItsWay),
            StatusCode::SERVICE_UNAVAILABLE,
            "{age}s old"
        );
    }
}

#[test]
fn an_older_status_is_not_asked_for_again() {
    for age in [601, 3_600, 86_400] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, WhatsAppSending::OnItsWay),
            StatusCode::OK,
            "{age}s old"
        );
    }
}

#[test]
fn a_status_ahead_of_the_clock_is_recent() {
    assert_eq!(
        whatsapp_unknown_id_http_status(-30, WhatsAppSending::OnItsWay),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[test]
fn nothing_is_asked_for_again_while_no_message_is_on_its_way() {
    // Every status up to 10 minutes old was asked for again: another app's message,
    // or one this process never sent, had Meta send its statuses for 10 minutes.
    for age in [-30, 0, 299, 600] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, WhatsAppSending::NoneOnItsWay),
            StatusCode::OK,
            "{age}s old"
        );
    }
}

#[test]
fn a_send_is_on_its_way_until_its_guard_is_dropped() {
    let sends = WhatsAppSendsOnTheirWay::default();
    assert_eq!(sends.at(Instant::now()), WhatsAppSending::NoneOnItsWay);

    let first = sends.start();
    let second = sends.start();
    assert_eq!(sends.at(Instant::now()), WhatsAppSending::OnItsWay);
    drop(first);
    assert_eq!(sends.at(Instant::now()), WhatsAppSending::OnItsWay);
    drop(second);
    assert_eq!(sends.at(Instant::now()), WhatsAppSending::NoneOnItsWay);
}

#[test]
fn a_send_counts_as_on_its_way_for_five_minutes_from_its_start() -> TestResult {
    let window = Duration::from_secs(WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS.unsigned_abs());
    let sends = WhatsAppSendsOnTheirWay::default();
    let before = Instant::now();
    let _on_its_way = sends.start();
    let after = Instant::now();

    // Node: a log created after now - SEND_ON_ITS_WAY_FOR_MS.
    let just_inside = before
        .checked_add(window - Duration::from_millis(1))
        .ok_or("no such instant")?;
    let at_the_end = after.checked_add(window).ok_or("no such instant")?;
    assert_eq!(sends.at(before), WhatsAppSending::OnItsWay);
    assert_eq!(sends.at(just_inside), WhatsAppSending::OnItsWay);
    assert_eq!(sends.at(at_the_end), WhatsAppSending::NoneOnItsWay);
    Ok(())
}

#[test]
fn windows_are_nodes() {
    // STATUS_SENT_AGAIN_WITHIN_MS and SEND_ON_ITS_WAY_FOR_MS.
    assert_eq!(WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS, 10 * 60);
    assert_eq!(WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS, 5 * 60);
}
