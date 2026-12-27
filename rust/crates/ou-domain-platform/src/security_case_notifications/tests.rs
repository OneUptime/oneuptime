use super::messages::*;
use super::*;
use crate::security_case_values::{NotificationChoice, NotificationChoiceKind};
use ou_markdown::FeedMarkdown;

fn facts() -> Facts {
    Facts {
        case_id: Uuid::nil(),
        project_id: Uuid::nil(),
        number: "CASE-7".to_string(),
        title: "Brute force on *ssh*".to_string(),
        priority: "High".to_string(),
        priority_color: "#f97316".to_string(),
        is_critical: false,
        status: "New".to_string(),
        source: "Detection Rule".to_string(),
        assignee: "Unassigned".to_string(),
        entities: vec![
            SecurityEntity::new("IP Address", "203.0.113.7"),
            SecurityEntity::new("User", "root"),
        ],
        mitre_tactics: vec!["TA0006".to_string()],
        detection_count: 1,
        project_name: "Acme".to_string(),
        url: "https://oneuptime.example.com/dashboard/p/security-events/cases/c".to_string(),
        description_html: String::new(),
    }
}

fn high_and_above() -> NotificationChoice {
    NotificationChoice {
        name: "High".to_string(),
        kind: NotificationChoiceKind::AndAbove,
    }
}

#[test]
fn a_new_case_at_a_persons_priority_reads_as_node_words_it() {
    let message = priority_reached_message(&facts(), true, &high_and_above(), None);
    assert_eq!(
        message.subject,
        "[CASE-7] New High security case: Brute force on *ssh*"
    );
    assert_eq!(message.event_type, EVENT_SECURITY_CASE_OPENED);
    assert_eq!(
        message.sms,
        "OneUptime: New High security case CASE-7: Brute force on *ssh*. Turn off in User Settings > Notification Settings."
    );
    assert_eq!(message.push_title, "New High security case CASE-7");
    assert_eq!(message.push_body, "Brute force on *ssh* (Acme)");
    assert_eq!(
        message.email_vars["reasonSentence"],
        "You can see this project's security cases, and you are told about cases at your chosen priority: High and above. Change it in User Settings > Notification Settings."
    );
    assert_eq!(
        message.email_vars["caseEntities"],
        "203.0.113.7 (IP Address), root (User)"
    );
    assert_eq!(
        message.email_vars["caseMitreTactics"],
        "TA0006 Credential Access"
    );
    assert!(!message.force_immediate);

    let risen = priority_reached_message(&facts(), false, &high_and_above(), None);
    assert_eq!(
        risen.subject,
        "[CASE-7] Security case is now High: Brute force on *ssh*"
    );
    assert_eq!(
        risen.email_vars["leadSentence"],
        "This security case in Acme is now High."
    );
    assert_eq!(
        risen.call,
        "This is a message from OneUptime. Security case CASE-7 is now High: Brute force on *ssh*. Open OneUptime to look into it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye."
    );
}

#[test]
fn an_assignment_names_the_team_and_who_made_it() {
    let to_team = assigned_message(&facts(), Some("SOC"), Some("Ana Lee"));
    assert_eq!(
        to_team.subject,
        "[CASE-7] Security case assigned to SOC: Brute force on *ssh*"
    );
    assert_eq!(
        to_team.email_vars["leadSentence"],
        "Ana Lee assigned this High security case to SOC, a team you are on."
    );
    assert_eq!(
        to_team.email_vars["reasonSentence"],
        "You are on SOC, the team this case is assigned to. Change these emails in User Settings > Notification Settings."
    );
    let to_you = assigned_message(&facts(), None, None);
    assert_eq!(
        to_you.email_vars["leadSentence"],
        "This High security case was assigned to you."
    );
    assert_eq!(
        to_you.sms,
        "OneUptime: Security case CASE-7 (High) is assigned to you: Brute force on *ssh*. Turn off in User Settings > Notification Settings."
    );
}

#[test]
fn a_target_alert_says_which_target_when_it_is_due_and_why_they_are_told() {
    let now = DateTime::parse_from_rfc3339("2026-12-16T10:12:00Z")
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default();
    let target = TargetFacts {
        target: CaseTarget::Acknowledge,
        alert: TargetAlertKind::AtRisk,
        due_at: now + chrono::Duration::minutes(3),
        target_in_minutes: Some(15),
        now,
    };
    let recipient = Recipient {
        user_id: Uuid::nil(),
        name: None,
        email: None,
        timezone: Some("Europe/Berlin".to_string()),
        clock_format: Some("24-hour".to_string()),
        language: None,
    };
    let audience = TargetAudience {
        why: WhyTold::NobodyOnCase,
        team_name: None,
        minimum: Some(high_and_above()),
    };
    let message = target_alert_message(&facts(), &target, &audience, &recipient);
    assert_eq!(
        message.subject,
        "[CASE-7] About to miss its acknowledge target: Brute force on *ssh*"
    );
    assert_eq!(
        message.email_vars["leadSentence"],
        "Nobody has taken this High security case on yet, and its acknowledge target is due in 3 minutes."
    );
    assert_eq!(
        message.email_vars["reasonSentence"],
        "Nobody is on this case yet, and you are told about cases at your chosen priority: High and above. Change these emails in User Settings > Notification Settings."
    );
    assert_eq!(
        message.email_vars["targetText"],
        "Acknowledge within 15 minutes"
    );
    assert_eq!(message.email_vars["dueTime"], "Dec 16, 2026, 11:15 CET");
    assert_eq!(
        message.email_vars["emailTitle"],
        "CASE-7 is about to miss its acknowledge target"
    );
    assert_eq!(
        message.push_body,
        "3 minutes left. High: Brute force on *ssh*"
    );
    assert!(message.force_immediate);

    let missed = TargetFacts {
        target: CaseTarget::Contain,
        alert: TargetAlertKind::Missed,
        target_in_minutes: Some(240),
        ..target
    };
    let on_team = TargetAudience {
        why: WhyTold::OnCase,
        team_name: Some("SOC".to_string()),
        minimum: None,
    };
    let message = target_alert_message(&facts(), &missed, &on_team, &recipient);
    assert_eq!(
        message.email_vars["leadSentence"],
        "This High security case is not contained yet, and it missed its contain target of 4 hours."
    );
    assert_eq!(
        message.call,
        "This is a message from OneUptime. Security case CASE-7, priority High, missed its contain target: Brute force on *ssh*. Open OneUptime to work it. To change these calls go to User Settings in the OneUptime Dashboard. Good bye."
    );
}

#[test]
fn a_notice_says_that_nobody_is_on_a_case_only_when_that_is_so() {
    for (why, reason) in [
        (WhyTold::OnCase, "You are on this case."),
        (WhyTold::NobodyOnCase, "Nobody is on this case, and you"),
        (
            WhyTold::NobodyOnCaseSeesIt,
            "Nobody this case is assigned to can see it, and you",
        ),
    ] {
        let facts = facts();
        for message in [
            ai_handed_off_message(&facts, "A person has to look at it.", why, "OneUptime AI"),
            step_regressed_message(&facts, "It got through again.", "Block it", why),
        ] {
            let said = message.email_vars["reasonSentence"].as_str();
            assert!(
                said.is_some_and(|said| said.starts_with(reason)),
                "{why:?}, {}: {said:?}",
                message.event_type
            );
        }
    }
}

#[test]
fn the_channels_get_the_case_in_a_few_escaped_lines() {
    let headline = FeedMarkdown::builder()
        .lit("🛡️ **New ")
        .text("High")
        .lit(" security case**")
        .build();
    assert_eq!(
        channel_markdown(&headline, &facts()),
        "🛡️ **New High security case**\n\n**[CASE-7](https://oneuptime.example.com/dashboard/p/security-events/cases/c)** Brute force on \\*ssh\\*\n\nPriority **High** · Status **New** · Unassigned\n\n1 detection\n\nEntities: `203.0.113.7` (IP Address), `root` (User)\n\nMITRE ATT&CK: TA0006 Credential Access"
    );
}

#[test]
fn a_job_names_its_kind_and_the_setup_test_case_is_known_by_its_key() {
    let job = case_reached_priority_job("p", "c", Some("u"));
    assert_eq!(job.payload["jobName"], SECURITY_CASE_NOTIFICATION_JOB);
    assert_eq!(job.payload["data"]["kind"], "PriorityReached");
    assert_eq!(job.payload["data"]["actorUserId"], "u");
    assert_eq!(job.delay, PRIORITY_NOTIFICATION_DELAY);
    assert!(case_assigned_job("p", "c", None, None, Some("u"), None).is_none());
    let assigned = case_assigned_job("p", "c", None, Some("t"), None, Some("Contain"));
    assert_eq!(
        assigned.map(|job| job.payload["data"].clone()),
        Some(json!({
            "kind": "Assigned", "projectId": "p", "securityCaseId": "c",
            "teamId": "t", "playbookName": "Contain"
        }))
    );
    assert!(is_setup_test_grouping_key("entity:203.0.113.77"));
    assert!(!is_setup_test_grouping_key("entity:203.0.113.78"));
    assert_eq!(people(1), "1 person");
    assert_eq!(people(3), "3 people");
    assert_eq!(
        hand_off_sentence("TakenOver"),
        Some("A person took the case over.")
    );
    assert_eq!(hand_off_sentence("Bored"), None);
}
