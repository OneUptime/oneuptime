//! The verify, resend and status routes every channel with a code shares
//! (Node's ChannelVerification): email, SMS, call, WhatsApp and the
//! incoming-call number. A code lives fifteen minutes, five wrong guesses
//! burn it, a resend waits sixty seconds, and a row that is not the
//! caller's - or whose owner left the project - is answered like one that
//! does not exist.

use crate::support::*;
use axum::http::StatusCode;
use ou_domain_core::users::{
    compute_verification_code_digest, issue_channel_verification_code,
    CHANNEL_ALREADY_VERIFIED_MESSAGE, CHANNEL_EXPIRED_MESSAGE, CHANNEL_INCORRECT_CODE_MESSAGE,
    CHANNEL_NOT_FOUND_MESSAGE, CHANNEL_NO_CODE_MESSAGE, CHANNEL_NO_ITEM_MESSAGE,
    CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE,
};
use ou_domain_core::{NotificationChannelRecord, VerificationChannelKind};
use serde_json::json;

pub const KINDS: [VerificationChannelKind; 5] = [
    VerificationChannelKind::Email,
    VerificationChannelKind::Sms,
    VerificationChannelKind::Call,
    VerificationChannelKind::WhatsApp,
    VerificationChannelKind::IncomingCallNumber,
];

pub const ROW: &str = "5e000000-0000-4000-8000-000000000001";
pub const OTHER_ROW: &str = "5e000000-0000-4000-8000-000000000002";
pub const CODE: &str = "123456";
const FIFTEEN_MINUTES_MS: i64 = 15 * 60_000;

/// `user`'s row of `kind` with `code` issued on it just now.
pub fn live_row(
    fx: &Fixture,
    kind: VerificationChannelKind,
    id: &str,
    user: &str,
    code: &str,
) -> NotificationChannelRecord {
    let mut row = channel(kind, id, user);
    row.verification_code_digest = Some(compute_verification_code_digest(
        &fx.state.config.encryption_secret,
        id,
        code,
    ));
    row.verification_code_expires_at_ms = Some(fx.now_ms() + FIFTEEN_MINUTES_MS);
    row.verification_code_sent_at_ms = Some(fx.now_ms());
    row
}

pub async fn row(
    fx: &Fixture,
    kind: VerificationChannelKind,
    id: &str,
) -> Res<NotificationChannelRecord> {
    fx.store
        .get_notification_channel(kind, id)
        .await?
        .ok_or_else(|| "the row is gone".into())
}

pub async fn verify(
    fx: &Fixture,
    kind: VerificationChannelKind,
    id: &str,
    code: &str,
) -> Res<Reply> {
    fx.post(&format!("{}/verify", api(kind)))
        .by_owner()
        .json(json!({ "itemId": id, "code": code }))
        .send()
        .await
}

pub async fn resend(fx: &Fixture, kind: VerificationChannelKind, id: &str) -> Res<Reply> {
    fx.post(&format!("{}/resend-verification-code", api(kind)))
        .by_owner()
        .json(json!({ "itemId": id }))
        .send()
        .await
}

pub fn api(kind: VerificationChannelKind) -> String {
    format!("/api{}", kind.route_prefix())
}

#[tokio::test]
async fn the_right_code_verifies_the_row_once_and_leaves_no_code_behind() -> TestResult {
    for kind in KINDS {
        let fx = Fixture::new()?;
        let mut issued = live_row(&fx, kind, ROW, OWNER, CODE);
        issued.verification_failed_attempts = 2;
        fx.store.insert_notification_channel(issued);

        verify(&fx, kind, ROW, CODE).await?.assert_ok();

        let verified = row(&fx, kind, ROW).await?;
        assert!(verified.is_verified, "{kind:?}");
        assert_eq!(verified.verification_code_digest, None);
        assert_eq!(verified.verification_code_expires_at_ms, None);
        assert_eq!(verified.verification_failed_attempts, 0);

        verify(&fx, kind, ROW, CODE)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_ALREADY_VERIFIED_MESSAGE);
    }
    Ok(())
}

#[tokio::test]
async fn verify_says_what_the_request_is_missing() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, OWNER, CODE));
    let uri = format!("{}/verify", api(kind));

    fx.post(&uri)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_ITEM_MESSAGE);
    fx.post(&uri)
        .by_owner()
        .json(json!({ "itemId": "   ", "code": CODE }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_ITEM_MESSAGE);
    fx.post(&uri)
        .by_owner()
        .json(json!({ "itemId": ROW }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_CODE_MESSAGE);
    fx.post(&uri)
        .by_owner()
        .json(json!({ "itemId": ROW, "code": " " }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_CODE_MESSAGE);

    // Nobody, a key, and a grant that cannot write are refused before the row is read.
    fx.post(&uri)
        .json(json!({ "itemId": ROW, "code": CODE }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
    fx.post(&uri)
        .with_api_key()
        .json(json!({ "itemId": ROW, "code": CODE }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A logged-in user session is required.",
        );
    fx.post(&uri)
        .through_read_only_mcp()
        .json(json!({ "itemId": ROW, "code": CODE }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.",
        );
    assert!(!row(&fx, kind, ROW).await?.is_verified);
    Ok(())
}

/// Somebody else's row, a row that does not exist, a malformed id and a
/// row of a project its owner is no longer in are all answered alike, and
/// none of them spends an attempt.
#[tokio::test]
async fn a_row_that_is_not_the_callers_is_answered_like_a_missing_one() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Email;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, MEMBER, CODE));

    for id in [ROW, OTHER_ROW, "not-a-row"] {
        verify(&fx, kind, id, CODE)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
        resend(&fx, kind, id)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    }
    assert_eq!(row(&fx, kind, ROW).await?.verification_failed_attempts, 0);

    // The owner's own row, once the owner has left the project.
    fx.store
        .insert_notification_channel(live_row(&fx, kind, OTHER_ROW, OWNER, CODE));
    let mut left = membership(OWNER_MEMBERSHIP, OWNERS_TEAM, OWNER, "owner@acme.test");
    left.has_accepted_invitation = false;
    fx.store.insert_team_member(left);
    verify(&fx, kind, OTHER_ROW, CODE)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    resend(&fx, kind, OTHER_ROW)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    let untouched = row(&fx, kind, OTHER_ROW).await?;
    assert!(!untouched.is_verified);
    assert_eq!(untouched.verification_failed_attempts, 0);
    Ok(())
}

#[tokio::test]
async fn a_code_whose_attempts_are_spent_refuses_even_the_right_code() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Call;
    let mut spent = live_row(&fx, kind, ROW, OWNER, CODE);
    spent.verification_failed_attempts = 5;
    fx.store.insert_notification_channel(spent);

    verify(&fx, kind, ROW, CODE)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE);
    let after = row(&fx, kind, ROW).await?;
    assert!(!after.is_verified);
    assert_eq!(after.verification_failed_attempts, 5);
    Ok(())
}

/// A row with no expiry recorded is expired, not never-expiring; neither it
/// nor a code past its expiry spends an attempt.
#[tokio::test]
async fn an_expired_code_is_refused_without_spending_an_attempt() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::WhatsApp;
    let mut no_expiry = live_row(&fx, kind, ROW, OWNER, CODE);
    no_expiry.verification_code_expires_at_ms = None;
    fx.store.insert_notification_channel(no_expiry);
    fx.store
        .insert_notification_channel(live_row(&fx, kind, OTHER_ROW, OWNER, CODE));
    fx.advance_ms(15 * 60_000 + 1);

    for id in [ROW, OTHER_ROW] {
        verify(&fx, kind, id, CODE)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_EXPIRED_MESSAGE);
        let after = row(&fx, kind, id).await?;
        assert!(!after.is_verified);
        assert_eq!(after.verification_failed_attempts, 0);
    }
    Ok(())
}

#[tokio::test]
async fn a_code_issued_for_another_row_or_the_stored_digest_is_a_wrong_code() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::IncomingCallNumber;
    let mut issued_elsewhere = live_row(&fx, kind, ROW, OWNER, CODE);
    issued_elsewhere.verification_code_digest =
        live_row(&fx, kind, OTHER_ROW, OWNER, CODE).verification_code_digest;
    fx.store.insert_notification_channel(issued_elsewhere);

    verify(&fx, kind, ROW, CODE)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_INCORRECT_CODE_MESSAGE);
    let digest = row(&fx, kind, ROW)
        .await?
        .verification_code_digest
        .unwrap_or_default();
    verify(&fx, kind, ROW, &digest)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_INCORRECT_CODE_MESSAGE);
    assert_eq!(row(&fx, kind, ROW).await?.verification_failed_attempts, 2);
    Ok(())
}

/// A resend writes a fresh code: a new digest, fifteen minutes to use it, a
/// zeroed attempt counter and the send time the cooldown counts from.
#[tokio::test]
async fn a_resend_issues_a_fresh_code_that_then_verifies() -> TestResult {
    for kind in KINDS {
        let fx = Fixture::new()?;
        // No code the server issues is "used-up", so the fresh digest can
        // never be the old one by chance.
        let mut used_up = live_row(&fx, kind, ROW, OWNER, "used-up");
        used_up.verification_failed_attempts = 5;
        used_up.verification_code_sent_at_ms = Some(fx.now_ms() - 61_000);
        fx.store.insert_notification_channel(used_up);

        resend(&fx, kind, ROW).await?.assert_ok();

        let fresh = row(&fx, kind, ROW).await?;
        assert_eq!(fresh.verification_failed_attempts, 0, "{kind:?}");
        assert_eq!(fresh.verification_code_sent_at_ms, Some(fx.now_ms()));
        assert_eq!(
            fresh.verification_code_expires_at_ms,
            Some(fx.now_ms() + FIFTEEN_MINUTES_MS)
        );
        assert_ne!(
            fresh.verification_code_digest,
            live_row(&fx, kind, ROW, OWNER, "used-up").verification_code_digest
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_issued_code_is_the_one_the_digest_on_the_row_accepts() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Email;
    let (issued, code) =
        issue_channel_verification_code(&fx.state, channel(kind, ROW, OWNER)).await?;
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(
        row(&fx, kind, ROW).await?.verification_code_digest,
        issued.verification_code_digest
    );

    verify(&fx, kind, ROW, &code).await?.assert_ok();
    assert!(row(&fx, kind, ROW).await?.is_verified);
    Ok(())
}

/// The function a channel's add flow sends its first code with refuses a
/// row whose owner is no longer a member, and a row that is already verified.
#[tokio::test]
async fn issuing_a_code_refuses_verified_rows_and_rows_of_former_members() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    let mut verified = channel(kind, ROW, OWNER);
    verified.is_verified = true;
    let refused = issue_channel_verification_code(&fx.state, verified).await;
    assert!(
        matches!(&refused, Err(e) if e.to_string() == "This phone number is already verified. You can close this dialog."),
        "{refused:?}"
    );

    let refused = issue_channel_verification_code(&fx.state, channel(kind, ROW, OUTSIDER)).await;
    assert!(
        matches!(&refused, Err(e) if e.to_string() == CHANNEL_NOT_FOUND_MESSAGE),
        "{refused:?}"
    );
    assert!(fx
        .store
        .get_notification_channel(kind, ROW)
        .await?
        .is_none());
    Ok(())
}

#[tokio::test]
async fn a_resend_is_refused_until_the_cooldown_has_passed() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    fx.store
        .insert_notification_channel(channel(kind, ROW, OWNER));

    resend(&fx, kind, ROW).await?.assert_ok();
    let first = row(&fx, kind, ROW).await?;

    fx.advance_ms(30_000);
    let refused = resend(&fx, kind, ROW).await?;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        row(&fx, kind, ROW).await?.verification_code_digest,
        first.verification_code_digest
    );

    fx.advance_ms(30_000);
    resend(&fx, kind, ROW).await?.assert_ok();
    assert_eq!(
        row(&fx, kind, ROW).await?.verification_code_sent_at_ms,
        Some(fx.now_ms())
    );
    Ok(())
}

#[tokio::test]
async fn resend_says_what_the_request_is_missing() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!(
        "{}/resend-verification-code",
        api(VerificationChannelKind::Call)
    );
    fx.post(&uri)
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_ITEM_MESSAGE);
    fx.post(&uri)
        .through_read_only_mcp()
        .json(json!({ "itemId": ROW }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.",
        );
    fx.post(&uri)
        .json(json!({ "itemId": ROW }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
    Ok(())
}

/// Node allows exactly five wrong guesses, each answered as a wrong code -
/// the one that spends the last attempt and burns the code included - and
/// only the next guess hears that the attempts are used up.
#[tokio::test]
async fn five_wrong_guesses_are_each_answered_as_wrong_and_burn_the_code() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, OWNER, CODE));

    for _ in 0..5 {
        verify(&fx, kind, ROW, "000000")
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_INCORRECT_CODE_MESSAGE);
    }
    let burned = row(&fx, kind, ROW).await?;
    assert_eq!(burned.verification_failed_attempts, 5);
    assert_eq!(burned.verification_code_digest, None);
    assert_eq!(burned.verification_code_expires_at_ms, None);

    for guess in ["000000", CODE] {
        verify(&fx, kind, ROW, guess)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE);
    }
    let after = row(&fx, kind, ROW).await?;
    assert!(!after.is_verified);
    assert_eq!(after.verification_failed_attempts, 5);
    Ok(())
}

#[tokio::test]
async fn the_right_code_on_the_last_attempt_still_verifies() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Email;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, OWNER, CODE));
    for _ in 0..4 {
        verify(&fx, kind, ROW, "999999")
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_INCORRECT_CODE_MESSAGE);
    }
    verify(&fx, kind, ROW, CODE).await?.assert_ok();
    let verified = row(&fx, kind, ROW).await?;
    assert!(verified.is_verified);
    assert_eq!(verified.verification_failed_attempts, 0);
    Ok(())
}

/// A row with an expiry but no code on it has nothing any guess can match:
/// the guess is counted and answered as wrong.
#[tokio::test]
async fn a_row_with_no_code_on_it_answers_every_guess_as_wrong() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Call;
    let mut no_code = live_row(&fx, kind, ROW, OWNER, CODE);
    no_code.verification_code_digest = None;
    fx.store.insert_notification_channel(no_code);
    verify(&fx, kind, ROW, CODE)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_INCORRECT_CODE_MESSAGE);
    assert_eq!(row(&fx, kind, ROW).await?.verification_failed_attempts, 1);
    Ok(())
}

/// Node treats the exact expiry instant as expired ("treats the exact
/// expiry instant as expired"); a millisecond before it the code still works.
#[tokio::test]
async fn a_code_stops_working_at_its_expiry_instant() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, OWNER, CODE));
    fx.store
        .insert_notification_channel(live_row(&fx, kind, OTHER_ROW, OWNER, CODE));

    fx.advance_ms(15 * 60_000 - 1);
    verify(&fx, kind, OTHER_ROW, CODE).await?.assert_ok();

    fx.advance_ms(1);
    verify(&fx, kind, ROW, CODE)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_EXPIRED_MESSAGE);
    assert_eq!(row(&fx, kind, ROW).await?.verification_failed_attempts, 0);
    Ok(())
}

/// A send time in the future means a clock went backwards, not that the
/// caller may send freely: Node answers it with the whole cooldown ("treats
/// a future send time as a full cooldown"), not the cooldown plus the skew.
#[tokio::test]
async fn a_send_time_in_the_future_is_a_whole_cooldown() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::WhatsApp;
    let mut skewed = channel(kind, ROW, OWNER);
    skewed.verification_code_sent_at_ms = Some(fx.now_ms() + 10_000);
    fx.store.insert_notification_channel(skewed);

    resend(&fx, kind, ROW).await?.assert_refused_for(
        60..=60,
        "Please wait 60 seconds before requesting another verification code.",
    );
    assert_eq!(row(&fx, kind, ROW).await?.verification_code_digest, None);
    Ok(())
}

/// Node's words for a resend inside the cooldown, rounded up to a whole
/// second and never "0 seconds" while the cooldown still runs; `Retry-After` says the same
/// (#20734).
#[tokio::test]
async fn a_resend_inside_the_cooldown_says_how_long_to_wait() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Email;
    fx.store
        .insert_notification_channel(channel(kind, ROW, OWNER));
    resend(&fx, kind, ROW).await?.assert_ok();

    fx.advance_ms(29_500);
    resend(&fx, kind, ROW).await?.assert_refused_for(
        31..=31,
        "Please wait 31 seconds before requesting another verification code.",
    );
    fx.advance_ms(30_000);
    resend(&fx, kind, ROW).await?.assert_refused_for(
        1..=1,
        "Please wait 1 seconds before requesting another verification code.",
    );
    Ok(())
}

/// Node compares `req.body.code.toString()`, so a code posted as a number
/// verifies ("compares codes as strings, so a numeric body still works"); a
/// zero or a non-code value is a missing code, as `!req.body.code` reads it.
#[tokio::test]
async fn a_code_posted_as_a_number_is_heard() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, OWNER, CODE));
    let uri = format!("{}/verify", api(kind));

    for missing in [json!(0), json!(true), json!(null)] {
        fx.post(&uri)
            .by_owner()
            .json(json!({ "itemId": ROW, "code": missing }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_CODE_MESSAGE);
    }
    fx.post(&uri)
        .by_owner()
        .json(json!({ "itemId": ROW, "code": 123456 }))
        .send()
        .await?
        .assert_ok();
    assert!(row(&fx, kind, ROW).await?.is_verified);
    Ok(())
}

/// An administrator's resend for somebody who has left the project says
/// nothing about their row - not even that it is verified - as Node's
/// assertOwnerIsProjectMember runs before the verified check.
#[tokio::test]
async fn a_resend_for_a_former_member_says_nothing_about_the_row() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Email;
    let mut verified = channel(kind, ROW, MEMBER);
    verified.is_verified = true;
    fx.store.insert_notification_channel(verified);
    let mut left = membership(MEMBER_MEMBERSHIP, OWNERS_TEAM, MEMBER, "member@acme.test");
    left.has_accepted_invitation = false;
    fx.store.insert_team_member(left);

    fx.post(&format!(
        "/api/user-notification-method-admin/user/{MEMBER}/email/{ROW}/resend-verification-code"
    ))
    .by_owner()
    .send()
    .await?
    .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    Ok(())
}

/// A resend for a row that is already verified is refused in the words of
/// the channel's own Node service.
#[tokio::test]
async fn a_resend_for_a_verified_row_says_so_in_the_channels_words() -> TestResult {
    let fx = Fixture::new()?;
    let cases = [
        (
            VerificationChannelKind::Email,
            "This email address is already verified. You can close this dialog.",
        ),
        (
            VerificationChannelKind::Sms,
            "This phone number is already verified. You can close this dialog.",
        ),
        (
            VerificationChannelKind::Call,
            "This phone number is already verified. You can close this dialog.",
        ),
        (
            VerificationChannelKind::WhatsApp,
            "WhatsApp number already verified",
        ),
        (
            VerificationChannelKind::IncomingCallNumber,
            "Phone Number already verified",
        ),
    ];
    for (kind, message) in cases {
        let mut verified = channel(kind, ROW, OWNER);
        verified.is_verified = true;
        fx.store.insert_notification_channel(verified);
        resend(&fx, kind, ROW)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    Ok(())
}

async fn status(fx: &Fixture, kind: VerificationChannelKind, id: &str) -> Res<Reply> {
    fx.post(&format!("{}/verification-status", api(kind)))
        .by_owner()
        .json(json!({ "itemId": id }))
        .send()
        .await
}

/// The verify dialog reads Node's VerificationCodeStatus: whether a code is
/// waiting (`active`), ran out (`expired`) or there is none, its times as
/// ISO 8601 strings, and when another may be sent.
#[tokio::test]
async fn the_status_says_where_the_code_stands_in_the_shape_the_dialog_reads() -> TestResult {
    for kind in KINDS {
        let fx = Fixture::new()?;
        fx.store
            .insert_notification_channel(channel(kind, ROW, OWNER));
        fx.store
            .insert_notification_channel(live_row(&fx, kind, OTHER_ROW, OWNER, CODE));

        let reply = status(&fx, kind, ROW).await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "isVerified": false,
                "codeState": "none",
                "codeSentAt": null,
                "codeExpiresAt": null,
                "resendAvailableInSeconds": 0,
                "cannotSendReason": null,
            }),
            "{kind:?}"
        );

        fx.advance_ms(20_000);
        assert_eq!(
            status(&fx, kind, OTHER_ROW).await?.json,
            json!({
                "isVerified": false,
                "codeState": "active",
                "codeSentAt": "2026-01-01T00:00:00.000Z",
                "codeExpiresAt": "2026-01-01T00:15:00.000Z",
                "resendAvailableInSeconds": 40,
                "cannotSendReason": null,
            })
        );

        fx.advance_ms(15 * 60_000 - 20_000);
        assert_eq!(
            status(&fx, kind, OTHER_ROW).await?.json,
            json!({
                "isVerified": false,
                "codeState": "expired",
                "codeSentAt": "2026-01-01T00:00:00.000Z",
                "codeExpiresAt": "2026-01-01T00:15:00.000Z",
                "resendAvailableInSeconds": 0,
                "cannotSendReason": null,
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_verified_row_or_a_spent_code_has_no_code_waiting() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Sms;
    let mut verified = live_row(&fx, kind, ROW, OWNER, CODE);
    verified.is_verified = true;
    fx.store.insert_notification_channel(verified);
    let mut spent = live_row(&fx, kind, OTHER_ROW, OWNER, CODE);
    spent.verification_failed_attempts = 5;
    fx.store.insert_notification_channel(spent);
    fx.advance_ms(1_000);

    assert_eq!(
        status(&fx, kind, ROW).await?.json,
        json!({
            "isVerified": true,
            "codeState": "none",
            "codeSentAt": null,
            "codeExpiresAt": null,
            "resendAvailableInSeconds": 0,
            "cannotSendReason": null,
        })
    );
    assert_eq!(
        status(&fx, kind, OTHER_ROW).await?.json,
        json!({
            "isVerified": false,
            "codeState": "none",
            "codeSentAt": null,
            "codeExpiresAt": null,
            "resendAvailableInSeconds": 59,
            "cannotSendReason": null,
        })
    );
    Ok(())
}

#[tokio::test]
async fn the_status_is_only_for_the_rows_owner_while_they_are_a_member() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Email;
    fx.store
        .insert_notification_channel(live_row(&fx, kind, ROW, MEMBER, CODE));
    let uri = format!("{}/verification-status", api(kind));

    for id in [ROW, OTHER_ROW, "not-a-row"] {
        status(&fx, kind, id)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
    }
    fx.post(&uri)
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NO_ITEM_MESSAGE);
    fx.post(&uri)
        .json(json!({ "itemId": ROW }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
    Ok(())
}

/// Verify answers an empty object (Node's sendEmptySuccessResponse); a
/// resend answers where the new code stands, as the status route would.
#[tokio::test]
async fn verify_answers_nothing_and_a_resend_answers_the_new_codes_status() -> TestResult {
    let fx = Fixture::new()?;
    let kind = VerificationChannelKind::Call;
    fx.store
        .insert_notification_channel(channel(kind, ROW, OWNER));
    fx.store
        .insert_notification_channel(live_row(&fx, kind, OTHER_ROW, OWNER, CODE));

    let verified = verify(&fx, kind, OTHER_ROW, CODE).await?;
    verified.assert_ok();
    assert_eq!(verified.json, json!({}));

    let resent = resend(&fx, kind, ROW).await?;
    resent.assert_ok();
    assert_eq!(
        resent.json,
        json!({
            "isVerified": false,
            "codeState": "active",
            "codeSentAt": "2026-01-01T00:00:00.000Z",
            "codeExpiresAt": "2026-01-01T00:15:00.000Z",
            "resendAvailableInSeconds": 60,
            "cannotSendReason": null,
        })
    );
    Ok(())
}

/// Verifying an SMS number creates default notification rules and also verifies
/// matching self-added UserCall numbers (`alsoVerifiedForCalls`), while leaving
/// admin-added call numbers unverified (#13889).
#[tokio::test]
async fn verifying_sms_auto_verifies_matching_self_added_call_and_creates_default_rules(
) -> TestResult {
    let fx = Fixture::new()?;
    let sms_id = "5e000000-0000-4000-8000-000000000011";
    let self_call_id = "5e000000-0000-4000-8000-000000000012";
    let admin_call_id = "5e000000-0000-4000-8000-000000000013";

    let mut sms = live_row(&fx, VerificationChannelKind::Sms, sms_id, OWNER, CODE);
    sms.address = "+1 (555) 123-0199".to_string();
    fx.store.insert_notification_channel(sms);

    let mut self_call = channel(VerificationChannelKind::Call, self_call_id, OWNER);
    self_call.address = "+15551230199".to_string();
    self_call.is_added_by_admin = false;
    fx.store.insert_notification_channel(self_call);

    let mut admin_call = channel(VerificationChannelKind::Call, admin_call_id, OWNER);
    admin_call.address = "+15551230199".to_string();
    admin_call.is_added_by_admin = true;
    fx.store.insert_notification_channel(admin_call);

    let reply = verify(&fx, VerificationChannelKind::Sms, sms_id, CODE).await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "alsoVerifiedForCalls": 1 }));

    let verified_sms = row(&fx, VerificationChannelKind::Sms, sms_id).await?;
    assert!(verified_sms.is_verified);
    assert!(verified_sms.referenced_by_rules_count >= 2);

    let verified_call = row(&fx, VerificationChannelKind::Call, self_call_id).await?;
    assert!(verified_call.is_verified);
    assert!(verified_call.referenced_by_rules_count >= 2);

    let untouched_admin_call = row(&fx, VerificationChannelKind::Call, admin_call_id).await?;
    assert!(!untouched_admin_call.is_verified);
    Ok(())
}

/// `verification-status` reports `cannotSendReason` when SMS/calls are disabled
/// on the project, balance is too low, or no Twilio account is configured, and
/// `resend-verification-code` refuses with that reason before consuming cooldown (#13889).
#[tokio::test]
async fn verification_status_and_resend_report_cannot_send_reason() -> TestResult {
    let fx = Fixture::new()?;
    let sms_id = "5e000000-0000-4000-8000-000000000021";
    fx.store
        .insert_notification_channel(channel(VerificationChannelKind::Sms, sms_id, OWNER));

    // 1. SMS turned off on project.
    let mut project = fx.store.get_project(PROJECT).await?.ok_or("no project")?;
    project.enable_sms_notifications = false;
    fx.store.upsert_project(project.clone()).await?;
    let st = status(&fx, VerificationChannelKind::Sms, sms_id).await?;
    st.assert_ok();
    let reason = st.json["cannotSendReason"]
        .as_str()
        .ok_or("expected cannotSendReason")?;
    assert!(reason.contains("SMS is off in this project"), "{reason}");
    resend(&fx, VerificationChannelKind::Sms, sms_id)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, reason);

    // 2. Balance too low under billing.
    // `upsert_project` intentionally does not overwrite balance columns on conflict so
    // concurrent charges are never clobbered (#21963), so update via the dedicated balance writer.
    project.enable_sms_notifications = true;
    fx.store.upsert_project(project).await?;
    fx.store
        .set_project_balance_and_reset_flags(PROJECT, "SmsOrCall", 50, false)
        .await?;
    let st = status(&fx, VerificationChannelKind::Sms, sms_id).await?;
    st.assert_ok();
    let reason = st.json["cannotSendReason"]
        .as_str()
        .ok_or("expected low balance reason")?;
    assert!(
        reason.contains("This project's balance is too low to send SMS"),
        "{reason}"
    );

    // 3. No Twilio account configured anywhere.
    fx.store
        .set_project_balance_and_reset_flags(PROJECT, "SmsOrCall", 5000, false)
        .await?;
    let mut global = fx.store.get_global_config().await?;
    global.twilio_configured = false;
    fx.store.set_global_config(global).await?;
    let st = status(&fx, VerificationChannelKind::Sms, sms_id).await?;
    st.assert_ok();
    let reason = st.json["cannotSendReason"]
        .as_str()
        .ok_or("expected no Twilio reason")?;
    assert!(
        reason.contains("No Twilio account is set up to send SMS"),
        "{reason}"
    );
    Ok(())
}

/// Codes tried and new codes asked for are counted per method, per person and per client address
/// before anything is read (Node's `VerificationCodeRateLimit`): within fifteen minutes the
/// eleventh try at one method is refused, and the sixth new code asked for one, whatever their
/// answers were, and is told when the next is taken (#20734); another method of the person's is
/// tried as before.
#[tokio::test]
async fn a_method_is_tried_and_asked_for_only_so_often() -> TestResult {
    for kind in KINDS {
        let fx = Fixture::new()?;
        fx.store
            .insert_notification_channel(live_row(&fx, kind, ROW, OWNER, CODE));
        // Tries at a method that is not the person's are answered as not found, and count.
        for _ in 0..10 {
            verify(&fx, kind, OTHER_ROW, CODE)
                .await?
                .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
        }
        verify(&fx, kind, OTHER_ROW, CODE)
            .await?
            .assert_refused_for(
                1..=900,
                "Too many verification attempts. Please try again later.",
            );
        for _ in 0..5 {
            resend(&fx, kind, OTHER_ROW)
                .await?
                .assert_error(StatusCode::BAD_REQUEST, CHANNEL_NOT_FOUND_MESSAGE);
        }
        resend(&fx, kind, OTHER_ROW).await?.assert_refused_for(
            1..=900,
            "Too many verification codes requested. Please try again later.",
        );

        verify(&fx, kind, ROW, CODE).await?.assert_ok();
        assert!(row(&fx, kind, ROW).await?.is_verified, "{kind:?}");
    }
    Ok(())
}
