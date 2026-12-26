use super::*;
use chrono::Duration;

const LINK: &str =
    "https://oneuptime.example.com/dashboard/p/on-call-duty/incoming-call-policies/i/logs/l";

fn at(seconds: i64) -> Option<DateTime<Utc>> {
    let start = DateTime::parse_from_rfc3339("2026-09-14T09:12:03Z").ok()?;
    Some(start.with_timezone(&Utc) + Duration::seconds(seconds))
}

/// Alice's phone rang for half a minute, and nobody answered.
fn a_missed_call() -> MissedCall {
    MissedCall {
        project_id: Uuid::from_u128(1),
        policy_id: Uuid::from_u128(2),
        id: Uuid::from_u128(3),
        policy_name: "Support Hotline".to_string(),
        project_name: "Acme".to_string(),
        caller: "+14155550999".to_string(),
        called_number: "+14155550102".to_string(),
        reason: MissedCallReason::NoAnswer,
        status_message: String::new(),
        started_at: at(0),
        ended_at: at(47),
        attempts: vec![an_attempt("NoAnswer", Some(30))],
        link: LINK.to_string(),
    }
}

fn an_attempt(status: &str, rang_for_seconds: Option<i64>) -> Attempt {
    Attempt {
        user: "Alice Martin".to_string(),
        phone: "+14155551001".to_string(),
        rule: "Rule 1".to_string(),
        status: status.to_string(),
        rang_for_seconds,
    }
}

fn told_an_owner(missed: &MissedCall) -> SendUserNotificationRequest {
    missed.request(Uuid::from_u128(4), false, &UserLocalePrefs::default())
}

fn in_the_email<'a>(request: &'a SendUserNotificationRequest, name: &str) -> &'a Value {
    request
        .email_envelope
        .vars
        .get(name)
        .unwrap_or(&Value::Null)
}

#[test]
fn each_channel_says_who_called_which_policy_and_how_it_ended() {
    let request = told_an_owner(&a_missed_call());
    assert_eq!(
        request.event_type,
        "Send missed call notification when I am the owner of the incoming call policy"
    );
    assert_eq!(
        request.email_envelope.subject,
        "Missed call from +14155550999 to Support Hotline"
    );
    assert!(request.email_envelope.is_subject_literal);
    assert_eq!(
        request.email_envelope.template_type.as_deref(),
        Some("IncomingCallPolicyOwnerMissedCall.hbs")
    );
    assert_eq!(
        request.sms_message,
        "OneUptime: Missed call: +14155550999 called Support Hotline. Nobody answered. Turn off in User Settings > Notification Settings."
    );
    assert_eq!(
        request.call_message,
        "This is a message from OneUptime. Missed call. +14155550999 called Support Hotline. Nobody answered. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
    );
    assert_eq!(request.push_title, "Missed call to Support Hotline");
    assert_eq!(
        request.push_body,
        "+14155550999 called. Nobody answered. Tap to open the call log."
    );
    assert_eq!(request.push_url.as_deref(), Some(LINK));
    assert!(
        request.whatsapp.is_none(),
        "Meta approved no template for it"
    );
}

#[test]
fn the_email_shows_the_call_and_who_was_rung() {
    let request = told_an_owner(&a_missed_call());
    for (name, value) in [
        ("policyName", "Support Hotline"),
        ("projectName", "Acme"),
        ("callerPhoneNumber", "+14155550999"),
        ("routingPhoneNumber", "+14155550102"),
        ("result", "Nobody answered"),
        ("explanation", "Nobody answered. OneUptime went through the escalation rules, then played your No Answer Message to the caller and ended the call."),
        ("hasAttempts", "true"),
        ("hasMoreAttempts", "false"),
        ("moreAttemptsCount", "0"),
        ("incomingCallLogViewLink", LINK),
        ("isOwner", "true"),
    ] {
        assert_eq!(in_the_email(&request, name), value, "{name}");
    }
    assert_eq!(
        in_the_email(&request, "attempts"),
        &json!([{
            "position": "1",
            "userName": "Alice Martin",
            "details": "Rule 1 · +14155551001 · No answer after 30 seconds",
        }])
    );
}

#[test]
fn a_project_owner_is_not_told_as_the_policys_owner_and_reads_their_own_clock() {
    let prefs = UserLocalePrefs {
        timezone: Some("Asia/Kolkata".to_string()),
        ..UserLocalePrefs::default()
    };
    let missed = a_missed_call();
    let request = missed.request(Uuid::from_u128(4), true, &prefs);
    assert_eq!(in_the_email(&request, "isOwner"), &Value::Null);
    let started = missed.started_at.map(|at| date_for(at, &prefs));
    assert_eq!(
        in_the_email(&request, "callStartedAt").as_str(),
        started.as_deref()
    );
    assert!(started.is_some_and(|started| started.contains("2:42") && !started.contains("<br/>")));

    let without_a_start = MissedCall {
        started_at: None,
        ..missed
    };
    let request = told_an_owner(&without_a_start);
    assert_eq!(in_the_email(&request, "callStartedAt"), "");
}

#[test]
fn a_caller_without_a_number_is_named_as_such() {
    for caller in ["", "  ", "unknown"] {
        let request = told_an_owner(&MissedCall {
            caller: caller.to_string(),
            called_number: "  ".to_string(),
            ..a_missed_call()
        });
        assert_eq!(
            request.email_envelope.subject,
            "Missed call from an unknown number to Support Hotline"
        );
        assert_eq!(
            in_the_email(&request, "callerPhoneNumber"),
            "an unknown number"
        );
        assert_eq!(in_the_email(&request, "routingPhoneNumber"), "");
    }
}

#[test]
fn each_ending_says_what_the_caller_went_through() {
    use MissedCallReason as Reason;
    let ended = |reason, status_message: &str| MissedCall {
        reason,
        status_message: status_message.to_string(),
        ..a_missed_call()
    };
    for (missed, result, explanation) in [
        (
            ended(Reason::CallerHungUp, ""),
            "Caller hung up before anyone answered",
            "The caller hung up after waiting 47 seconds, before anyone answered.",
        ),
        (
            MissedCall { ended_at: None, ..ended(Reason::CallerHungUp, "") },
            "Caller hung up before anyone answered",
            "The caller hung up, before anyone answered.",
        ),
        (
            ended(Reason::EndNotTold, "OneUptime was not told how this call ended. Most likely the caller hung up while a message was read to them."),
            "Nobody answered",
            "OneUptime was not told how this call ended. Most likely the caller hung up while a message was read to them.",
        ),
        (
            ended(Reason::NoOneAvailable, ""),
            "Nobody was available",
            "Nobody was rung. No escalation rule had an on-call user with a verified incoming call number, so OneUptime played your No One Available Message to the caller and ended the call.",
        ),
        (
            ended(Reason::PolicyDisabled, "Policy is disabled"),
            "Policy is disabled",
            "Nobody was rung because this incoming call policy is disabled. The caller was told the service is disabled and the call ended.",
        ),
        (
            ended(Reason::Failed, "  The provider could not be reached "),
            "Call could not be routed",
            "The call could not be routed to anyone: The provider could not be reached",
        ),
        (
            ended(Reason::Failed, ""),
            "Call could not be routed",
            "The call could not be routed to anyone.",
        ),
    ] {
        let request = told_an_owner(&missed);
        assert_eq!(in_the_email(&request, "result"), result);
        assert_eq!(in_the_email(&request, "explanation"), explanation);
        assert!(request.sms_message.contains(result), "{}", request.sms_message);
        assert!(request.call_message.contains(result), "{}", request.call_message);
        assert!(request.push_body.contains(result), "{}", request.push_body);
    }
}

#[test]
fn each_attempt_says_how_it_ended() {
    for (status, rang_for_seconds, result) in [
        ("NoAnswer", Some(30), "No answer after 30 seconds"),
        ("NoAnswer", None, "No answer"),
        ("CallerHungUp", Some(11), "Caller hung up after 11 seconds"),
        ("Busy", Some(2), "Line busy"),
        ("Failed", Some(1), "Call failed"),
        ("Connected", Some(42), "Answered"),
        ("Completed", Some(42), "Answered"),
        ("Ringing", None, "Ringing"),
        ("", None, "Unknown"),
    ] {
        assert_eq!(an_attempt(status, rang_for_seconds).result(), result);
    }
    let nothing_known = Attempt {
        user: String::new(),
        phone: String::new(),
        rule: String::new(),
        ..an_attempt("CallerHungUp", Some(11))
    };
    assert_eq!(
        nothing_known.listed(1),
        json!({
            "position": "1",
            "userName": "Unknown user",
            "details": "Caller hung up after 11 seconds",
        })
    );
}

#[test]
fn the_email_lists_the_first_twenty_five_and_counts_the_others() {
    for (rung, listed, more) in [(0, 0, "0"), (25, 25, "0"), (31, 25, "6")] {
        let request = told_an_owner(&MissedCall {
            attempts: vec![an_attempt("NoAnswer", Some(30)); rung],
            ..a_missed_call()
        });
        let attempts = in_the_email(&request, "attempts").as_array();
        assert_eq!(attempts.map(Vec::len), Some(listed));
        assert_eq!(
            in_the_email(&request, "hasAttempts"),
            &(rung > 0).to_string()
        );
        assert_eq!(
            in_the_email(&request, "hasMoreAttempts"),
            &(rung > listed).to_string()
        );
        assert_eq!(in_the_email(&request, "moreAttemptsCount"), more);
    }
}

#[test]
fn a_time_is_said_in_its_largest_units() {
    for (seconds, said) in [
        (0, "0 seconds"),
        (1, "1 second"),
        (47, "47 seconds"),
        (60, "1 minute"),
        (61, "1 minute 1 second"),
        (125, "2 minutes 5 seconds"),
        (3600, "1 hour"),
        (3725, "1 hour 2 minutes"),
        (7260, "2 hours 1 minute"),
    ] {
        assert_eq!(duration(seconds), said);
    }
    let a_little_later = at(10).map(|later| later + Duration::milliseconds(400));
    assert_eq!(seconds_between(at(0), a_little_later), Some(10));
    assert_eq!(seconds_between(at(0), None), None);
    assert_eq!(seconds_between(None, at(0)), None);
    assert_eq!(seconds_between(at(5), at(0)), None);
}
