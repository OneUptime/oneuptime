use super::*;
use ou_config::EnvSource;

#[test]
fn a_title_is_one_line_cut_to_the_column() {
    assert_eq!(
        truncate_title(Some("  War\n room\u{a0} 2 ")).as_deref(),
        Some("War room 2")
    );
    assert_eq!(truncate_title(Some(" \t ")), None);
    assert_eq!(truncate_title(None), None);
    let long = "é".repeat(600);
    let cut = truncate_title(Some(&long)).unwrap_or_default();
    assert_eq!(ou_model_hooks::js::length(&cut), MAX_TITLE_LENGTH);
    assert!(cut.ends_with("é…"));
}

#[test]
fn meeting_request_text_names_the_record_and_omits_private_title() {
    let (title, desc) = meeting_request_text(
        "Incident",
        "INC-42",
        Some("  Checkout\n  is down "),
        "https://ou.test/dashboard/p1/incidents/i1",
    );
    assert_eq!(title, "INC-42: Checkout is down");
    assert_eq!(
        desc,
        "Video call for incident INC-42, started by OneUptime. Incident details: https://ou.test/dashboard/p1/incidents/i1"
    );

    let (private_title, private_desc) = meeting_request_text(
        "Incident",
        "INC-42",
        None,
        "https://ou.test/dashboard/p1/incidents/i1",
    );
    assert_eq!(private_title, "Incident INC-42");
    assert_eq!(
        private_desc,
        "Video call for incident INC-42, started by OneUptime. Incident details: https://ou.test/dashboard/p1/incidents/i1"
    );
}

#[test]
fn failed_feed_markdown_matches_node_wording() {
    assert_eq!(
        failed_feed_markdown("Incident", "Sev1 *war* room", "Zoom returned 403").to_string(),
        "⚠️ The video call the **Sev1 \\*war\\* room** workspace notification rule asks for could not be started. Start one from this incident's page instead.\n\nZoom returned 403"
    );
    assert_eq!(
        failed_feed_markdown("Alert", "", "No channel").to_string(),
        "⚠️ The video call a workspace notification rule asks for could not be started. Start one from this alert's page instead.\n\nNo channel"
    );
}

#[test]
fn a_link_of_one_s_own_is_a_full_https_link_without_credentials() {
    assert_eq!(
        validate_meeting_link(" https://meet.jit.si/war-room ", "Join link"),
        Ok(())
    );
    for (link, refusal) in [
        ("", "Join link is required."),
        (
            "meet.jit.si/war-room",
            "Join link must be a full https link, such as https://example.zoom.us/j/1234567890.",
        ),
        (
            "http://meet.jit.si/war-room",
            "Join link must be an https link.",
        ),
        (
            "https://ana:secret@meet.jit.si/war-room",
            "Join link must not contain a user name or password.",
        ),
    ] {
        assert_eq!(
            validate_meeting_link(link, "Join link"),
            Err(refusal.to_string()),
            "{link}"
        );
    }
    let long = format!("https://meet.jit.si/{}", "a".repeat(2048));
    assert_eq!(
        validate_meeting_link(&long, "Meeting link"),
        Err("Meeting link must be at most 2048 characters.".to_string())
    );
}

#[test]
fn provider_join_urls_and_zoom_api_url_are_checked_as_node_checked_them() {
    assert!(is_zoom_join_url("https://zoom.us/j/123"));
    assert!(is_zoom_join_url("https://us02web.zoom.us/j/123"));
    assert!(is_zoom_join_url("https://acme.zoomgov.com/j/123"));
    assert!(!is_zoom_join_url("https://evilzoom.us/j/123"));
    assert!(!is_zoom_join_url("http://zoom.us/j/123"));

    assert_eq!(
        zoom_api_base_url(Some("https://us02.zoom.us"), DEFAULT_ZOOM_API_BASE),
        "https://us02.zoom.us/v2"
    );
    assert_eq!(
        zoom_api_base_url(Some("https://evil.example"), DEFAULT_ZOOM_API_BASE),
        DEFAULT_ZOOM_API_BASE
    );

    assert!(is_google_meet_url("https://meet.google.com/abc-defg-hij"));
    assert!(!is_google_meet_url("https://evil.meet.google.com/abc"));

    assert!(is_teams_join_url(
        "https://teams.microsoft.com/l/meetup-join/1"
    ));
    assert!(is_teams_join_url(
        "https://gov.teams.microsoft.us/l/meetup-join/1"
    ));
    assert!(is_teams_join_url("https://teams.live.com/meet/1"));
    assert!(is_teams_join_url(
        "https://teams.cloud.microsoft/l/meetup-join/1"
    ));
    assert!(!is_teams_join_url("https://evil.example/l/meetup-join/1"));
}

#[test]
fn google_service_account_json_rejects_untrusted_token_uri_and_bad_pem() {
    let bad_host = json!({
        "client_email": "svc@proj.iam.gserviceaccount.com",
        "private_key": "not-a-pem",
        "token_uri": "https://evil.example/token",
    })
    .to_string();
    assert_eq!(
        parse_google_service_account_json(&bad_host).err().as_deref(),
        Some("Service account JSON key has a token_uri that is not on a Google host, such as https://oauth2.googleapis.com/token.")
    );

    let bad_pem = json!({
        "client_email": "svc@proj.iam.gserviceaccount.com",
        "private_key": "not-a-pem",
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string();
    assert_eq!(
        parse_google_service_account_json(&bad_pem).err().as_deref(),
        Some("Service account JSON key has a private_key that is not a readable PEM private key. Paste the key file exactly as downloaded.")
    );
}

#[test]
fn a_huddle_is_its_channel_s() {
    assert_eq!(
        slack_huddle_url("T0123ABCD", " C042 ").as_deref(),
        Ok("https://app.slack.com/huddle/T0123ABCD/C042")
    );
    assert!(slack_huddle_url("t0123", "C042").is_err());
    assert!(slack_huddle_url("T0123", "C042/../x").is_err());
    assert!(is_slack_huddle_link("https://app.slack.com/huddle/T1/C1"));
    assert!(is_slack_huddle_link("https://app.slack.com/HUDDLE/T1/C1"));
    assert!(!is_slack_huddle_link("https://app.slack.com/client/T1"));
    assert!(!is_slack_huddle_link("https://acme.slack.com/huddle/T1/C1"));
    assert!(is_server_write(&InteractionProps::root()));
    let in_a_project = InteractionProps {
        tenant_id: Some("p".to_string()),
        ..InteractionProps::root()
    };
    assert!(!is_server_write(&in_a_project));
}

#[test]
fn previous_encryption_secret_reads_registered_env_key_only() {
    let with_registered = EnvSource::from_pairs([("ENCRYPTION_SECRET_PREVIOUS", "old-rot-key")]);
    assert_eq!(
        hooks::previous_encryption_secret_from_env(&with_registered).as_deref(),
        Some("old-rot-key")
    );

    let with_empty = EnvSource::from_pairs([("ENCRYPTION_SECRET_PREVIOUS", "")]);
    assert_eq!(
        hooks::previous_encryption_secret_from_env(&with_empty),
        None
    );

    // Regression check: unregistered `PREVIOUS_ENCRYPTION_SECRET` must not be read.
    let with_unregistered =
        EnvSource::from_pairs([("PREVIOUS_ENCRYPTION_SECRET", "wrong-var-name")]);
    assert_eq!(
        hooks::previous_encryption_secret_from_env(&with_unregistered),
        None
    );
}
