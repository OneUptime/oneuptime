use super::*;

#[test]
fn a_record_s_stored_channels_are_read_as_stored_json_is() {
    let channels = read_channels(&json!([
        { "id": "C1", "workspaceType": "Slack", "name": "inc-42" },
        { "id": "C1", "workspaceType": "Slack", "name": "inc-42 again" },
        { "id": "C1", "workspaceType": "Mattermost", "name": "inc-42", "teamId": "t" },
        { "id": "", "workspaceType": "Slack" },
        { "id": "C2", "workspaceType": "Discord" },
        { "workspaceType": "Slack" },
        "C3",
        null,
    ]));
    assert_eq!(
        channels,
        vec![
            StoredChannel {
                id: "C1".to_string(),
                workspace_type: WorkspaceType::Slack,
                name: "inc-42".to_string(),
                team_id: None,
            },
            StoredChannel {
                id: "C1".to_string(),
                workspace_type: WorkspaceType::Mattermost,
                name: "inc-42".to_string(),
                team_id: Some("t".to_string()),
            },
        ]
    );
    assert!(read_channels(&json!({ "id": "C1" })).is_empty());
    assert!(read_channels(&Value::Null).is_empty());
}

#[test]
fn the_feed_sentence_names_the_channel_and_who_was_added() {
    let url = Some("https://slack.com/app_redirect?channel=C0INC42&team=T0ACME");
    assert_eq!(
        feed_markdown(WorkspaceType::Slack, "inc-42", None, true, &[]).as_str(),
        "👥 Joined the Slack channel #inc-42."
    );
    assert_eq!(
        feed_markdown(WorkspaceType::Slack, "inc-42", url, true, &[]).as_str(),
        "👥 Joined the Slack channel [#inc-42](https://slack.com/app_redirect?channel=C0INC42&team=T0ACME)."
    );
    assert_eq!(
        feed_markdown(WorkspaceType::Mattermost, "inc-42", None, true, &[]).as_str(),
        "👥 Joined the Mattermost channel inc-42."
    );
    assert_eq!(
        feed_markdown(WorkspaceType::Mattermost, " ", None, true, &[]).as_str(),
        "👥 Joined the Mattermost channel channel."
    );
    let bob = FeedMarkdown::link(MarkdownArg::Text("Bob Jones"), "https://x.test/users/b");
    let carol = FeedMarkdown::link(MarkdownArg::Text("Carol Lee"), "https://x.test/users/c");
    let erin = FeedMarkdown::link(MarkdownArg::Text("Erin Wu"), "https://x.test/users/e");
    assert_eq!(
        feed_markdown(WorkspaceType::Slack, "inc-42", url, true, std::slice::from_ref(&bob)).as_str(),
        "👥 Joined the Slack channel [#inc-42](https://slack.com/app_redirect?channel=C0INC42&team=T0ACME) and added **[Bob Jones](https://x.test/users/b)** to it."
    );
    assert_eq!(
        feed_markdown(WorkspaceType::Slack, "inc-42", None, false, &[bob.clone(), carol.clone()]).as_str(),
        "👥 Added **[Bob Jones](https://x.test/users/b)** and **[Carol Lee](https://x.test/users/c)** to the Slack channel #inc-42."
    );
    assert_eq!(
        feed_markdown(WorkspaceType::Matrix, "Ops room", None, false, &[bob, carol, erin]).as_str(),
        "👥 Added **[Bob Jones](https://x.test/users/b)**, **[Carol Lee](https://x.test/users/c)** and **[Erin Wu](https://x.test/users/e)** to the Matrix channel Ops room."
    );
    // A name full of Markdown reads as typed.
    let marked = feed_markdown(WorkspaceType::Mattermost, "*inc* [x](y)", None, true, &[]);
    assert!(!marked.as_str().contains("*inc*"), "{}", marked.as_str());
    assert!(!marked.as_str().contains("[x](y)"), "{}", marked.as_str());
}

#[test]
fn a_slack_channel_is_written_once_with_its_hash() {
    assert_eq!(slack_channel_label("#inc-42"), "#inc-42");
    assert_eq!(slack_channel_label("  inc-42 "), "#inc-42");
    assert_eq!(slack_channel_label(""), "#channel");
    assert_eq!(slack_channel_label("##"), "#channel");
}

#[test]
fn what_slack_said_of_somebody_is_remembered_as_node_remembers_it() {
    let user = Uuid::new_v4();
    let person = KnownPerson {
        name: "Bob".to_string(),
        is_bot: false,
        is_deactivated: true,
        user_id: Some(user),
    };
    assert_eq!(
        KnownPerson::from_cache_value(&person.to_cache_value()),
        Some(person)
    );
    assert_eq!(KnownPerson::from_cache_value("{\"isBot\":true}"), None);
    assert_eq!(KnownPerson::from_cache_value("not json"), None);
    let no_user = KnownPerson::from_cache_value("{\"name\":\"Ann\",\"userId\":\"nope\"}");
    assert_eq!(no_user.and_then(|person| person.user_id), None);
}

#[test]
fn each_slack_refusal_of_an_invitation_says_what_it_means() {
    let public = SlackChannel {
        name: "inc-42".to_string(),
        is_private: false,
        is_archived: false,
    };
    let private = SlackChannel {
        is_private: true,
        ..public.clone()
    };
    let step = |code: &str, channel: &SlackChannel, may_join: bool| match invite_step(
        Err(SlackRefusal(code.to_string())),
        channel,
        may_join,
    ) {
        InviteStep::Join => "join".to_string(),
        InviteStep::Outcome(outcome) => outcome.as_str().to_string(),
        InviteStep::Channel(state) => format!("channel {}", state.as_str()),
    };
    assert_eq!(step("already_in_channel", &public, true), "already-in");
    assert_eq!(step("not_in_channel", &public, true), "join");
    assert_eq!(
        step("not_in_channel", &public, false),
        "channel unreachable"
    );
    assert_eq!(
        step("not_in_channel", &private, true),
        "channel unreachable"
    );
    assert_eq!(step("is_archived", &public, true), "channel archived");
    assert_eq!(
        step("channel_not_found", &public, true),
        "channel unreachable"
    );
    assert_eq!(
        step("token_revoked", &public, true),
        "channel not-connected"
    );
    assert_eq!(
        step("team_access_not_granted", &public, true),
        "channel workspace-not-added"
    );
    assert_eq!(step("user_is_restricted", &public, true), "guest");
    assert_eq!(step("ura_max_channels", &public, true), "guest");
    assert_eq!(step("ratelimited", &public, true), "try-again");
    assert_eq!(step("cant_invite", &public, true), "refused");
    assert!(matches!(
        invite_step(Ok(()), &public, true),
        InviteStep::Outcome(AddOutcome::Added)
    ));
}

#[test]
fn answers_are_written_as_the_page_reads_them() {
    let user = Uuid::new_v4();
    let answer = AddAnswer {
        channel_state: Some(ChannelState::Archived),
        results: vec![AddResult {
            user_id: user,
            name: "Bob".to_string(),
            outcome: AddOutcome::NotProjectMember,
        }],
    };
    assert_eq!(
        answer.to_json(),
        json!({
            "channelState": "archived",
            "results": [{ "userId": user.to_string(), "name": "Bob", "outcome": "not-project-member" }]
        })
    );
    assert_eq!(AddAnswer::default().to_json(), json!({ "results": [] }));
    let channel = RecordChannel {
        channel_id: "C1".to_string(),
        workspace_type: WorkspaceType::MicrosoftTeams,
        name: "inc-42".to_string(),
        url: None,
        is_private: None,
        state: ChannelState::ManagedInTeams,
        people: vec![ChannelPerson {
            key: "U1".to_string(),
            name: "Ann".to_string(),
            user_id: None,
            has_profile_picture: false,
            is_viewer: true,
        }],
        people_count: 3,
        viewer: ViewerStatus::NotFound,
        team_name: Some("Ops".to_string()),
    };
    assert_eq!(
        channels_to_json(&[channel], true),
        json!({
            "canAddPeople": true,
            "channels": [{
                "channelId": "C1",
                "workspaceType": "MicrosoftTeams",
                "name": "inc-42",
                "isPrivate": null,
                "state": "managed-in-teams",
                "people": [{ "key": "U1", "name": "Ann", "isViewer": true }],
                "peopleCount": 3,
                "viewer": "not-found",
                "teamName": "Ops"
            }]
        })
    );
    assert_eq!(
        noun_of(WorkspaceEventType::ScheduledMaintenance),
        "maintenance event"
    );
    assert_eq!(noun_of(WorkspaceEventType::AlertEpisode), "episode");

    // Record::feed lookup across every supported WorkspaceEventType + database/unavailable error helpers
    for et in [
        WorkspaceEventType::Incident,
        WorkspaceEventType::Alert,
        WorkspaceEventType::IncidentEpisode,
        WorkspaceEventType::AlertEpisode,
        WorkspaceEventType::ScheduledMaintenance,
        WorkspaceEventType::Monitor,
    ] {
        let rec = ChannelRecord {
            kind: et,
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
        };
        let _ = rec.feed();
    }
    let db_err = sqlx::Error::PoolClosed;
    assert!(database(&db_err).contains("could not be read"));
    assert!(matches!(unavailable(&db_err), AddError::Unavailable(_)));
}
