//! Whether Meta is asked to send a WhatsApp status again (`503`) when no log has its
//! message's id yet, as Node's `App/FeatureSet/Notification/API/WhatsApp.ts` decides:
//! the status happened at most 10 minutes ago (`isRecentStatus`) and a send may still
//! be on its way (`isSendOnItsWay`).

use http::StatusCode;
use ou_notifications::messaging_push::{
    WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS, WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS,
};
use ou_notifications::whatsapp_unknown_id_http_status;

#[test]
fn a_status_up_to_ten_minutes_old_is_asked_for_again_while_a_send_is_on_its_way() {
    // A status 5 to 10 minutes old was answered 200: Meta never sent it again, and the
    // status of a message whose id was written late was lost.
    for age in [0, 299, 300, 301, 599, 600] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, false),
            StatusCode::SERVICE_UNAVAILABLE,
            "{age}s old"
        );
    }
}

#[test]
fn an_older_status_is_not_asked_for_again() {
    for age in [601, 3_600, 86_400] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, false),
            StatusCode::OK,
            "{age}s old"
        );
    }
}

#[test]
fn a_status_ahead_of_the_clock_is_recent() {
    assert_eq!(
        whatsapp_unknown_id_http_status(-30, false),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[test]
fn nothing_is_asked_for_again_while_nothing_is_being_sent() {
    for age in [-30, 0, 600] {
        assert_eq!(
            whatsapp_unknown_id_http_status(age, true),
            StatusCode::OK,
            "{age}s old"
        );
    }
}

#[test]
fn windows_are_nodes() {
    // STATUS_SENT_AGAIN_WITHIN_MS and SEND_ON_ITS_WAY_FOR_MS.
    assert_eq!(WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS, 10 * 60);
    assert_eq!(WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS, 5 * 60);
}
