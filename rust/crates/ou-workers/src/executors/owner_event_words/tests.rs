use super::episodes::*;
use super::*;
use chrono::Utc;
use uuid::Uuid;

#[test]
fn records_are_named_as_node_names_them() {
    assert_eq!(
        record_identifier(Some("INC-7"), Some(7), "DB"),
        "INC-7 (DB)"
    );
    assert_eq!(record_identifier(None, Some(7), "DB"), "#7 (DB)");
    assert_eq!(record_identifier(None, None, "DB"), "DB");
    assert_eq!(
        numbered_identifier("#3", Some(3), "Upgrade"),
        "#3 (Upgrade)"
    );
    assert_eq!(numbered_identifier("", None, "Upgrade"), "Upgrade");
    assert_eq!(hash_number(Some(7)), "#7");
    assert_eq!(hash_number(None), "");
    assert_eq!(prefixed_or_raw(Some("SM-3"), Some(3), "N/A"), "SM-3");
    assert_eq!(prefixed_or_raw(None, Some(3), "N/A"), "3");
    assert_eq!(prefixed_or_raw(None, None, "N/A"), "N/A");
}

#[test]
fn an_inline_preheader_keeps_the_parts_that_say_something_cut_to_160() {
    assert_eq!(
        inline_preheader(&["Resolved", "", "Was Firing for 3\u{a0}minutes"]),
        "Resolved · Was Firing for 3\u{a0}minutes"
    );
    let long = "a".repeat(200);
    assert_eq!(inline_preheader(&[&long]).len(), 160);
    assert_eq!(inline_preheader(&["", ""]), "");
}

#[test]
fn a_previous_state_says_how_long_it_lasted() {
    let previous = Previous {
        state: Some(("Firing".to_string(), Some("#ef4444".to_string()))),
        duration: "3\u{a0}minutes".to_string(),
    };
    assert_eq!(previous.duration_text(), "Was Firing for 3\u{a0}minutes");
    assert_eq!(from_previous(Some(&previous)), " from Firing");
    assert_eq!(from_previous(None), "");
    let gone = Previous {
        state: None,
        duration: "3\u{a0}minutes".to_string(),
    };
    assert_eq!(gone.duration_text(), "");
    assert_eq!(from_previous(Some(&gone)), "");
}

#[test]
fn a_batch_is_ordered_by_when_its_rows_were_made_then_by_id() {
    let at = Utc::now();
    let (a, b) = (Uuid::from_u128(2), Uuid::from_u128(1));
    let mut members = vec![
        BatchMember {
            id: a,
            record_id: a,
            added_at: None,
            created_at: Some(at),
        },
        BatchMember {
            id: b,
            record_id: b,
            added_at: None,
            created_at: Some(at),
        },
    ];
    in_batch_order(&mut members);
    assert_eq!(members[0].id, b);
}

#[tokio::test]
async fn announcement_push_opens_announcement_and_distinguishes_scheduled_from_posted(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = crate::test_helpers::test_deps(pool);
    let project_id = Uuid::new_v4();
    let page_id = Uuid::new_v4();
    let announcement_id = Uuid::new_v4();
    let page = (page_id, "Acme Status".to_string());
    let expected_url = format!(
        "{}/dashboard/{project_id}/status-pages/announcements/{announcement_id}",
        deps.public_base_url()
    );

    let posted = announcement_words(
        &deps,
        project_id,
        announcement_id,
        "Network upgrade",
        Some("Details"),
        &page,
        None,
        Some(true),
    );
    assert_eq!(posted.push.title, "Status Page Announcement Posted");
    assert!(posted
        .push
        .body
        .contains("posted on status page Acme Status"));
    assert_eq!(posted.push.url.as_deref(), Some(expected_url.as_str()));

    let at = Utc::now() + chrono::Duration::days(3);
    let scheduled = announcement_words(
        &deps,
        project_id,
        announcement_id,
        "Network upgrade",
        Some("Details"),
        &page,
        Some((at, "Dec 30, 2026, 9:00 AM EST".to_string())),
        Some(true),
    );
    assert_eq!(scheduled.push.title, "Status Page Announcement Scheduled");
    assert!(scheduled
        .push
        .body
        .contains("scheduled on status page Acme Status"));
    assert!(scheduled
        .push
        .body
        .contains("shows from Dec 30, 2026, 9:00 AM EST"));
    assert_eq!(scheduled.push.url.as_deref(), Some(expected_url.as_str()));
    assert_eq!(scheduled.dates, vec![("showAnnouncementAt", at)]);
    Ok(())
}

#[tokio::test]
async fn live_pg_owner_event_words_helpers_cover_declared_by_identified_at_and_unhandled_kind(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = crate::test_helpers::test_deps(pool.clone());
    let pid = Uuid::new_v4();
    let pid_str = pid.to_string();
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "Project",
        serde_json::json!({ "_id": pid, "name": "OEW", "slug": "oew" }),
    )
    .await?;

    // Unhandled kind in prepare() returns Ok(None).
    let notice = Notice::of(
        OwnerNotificationKind::IncidentOwnerAdded,
        pid,
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    assert!(prepare(&deps, &notice).await?.is_none());

    // declared_by: user (name + email) -> probe name -> "OneUptime" fallback!
    let uid = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        "",
        "User",
        serde_json::json!({ "_id": uid, "name": "Jane Doe", "email": "jane@example.com" }),
    )
    .await?;
    let probe_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "Probe",
        serde_json::json!({
            "_id": probe_id,
            "name": "EU Probe",
            "key": "k-oew",
            "probeVersion": "1.0.0",
            "isGlobalProbe": false,
            "shouldAutoEnableProbeOnNewMonitors": false
        }),
    )
    .await?;
    assert_eq!(
        declared_by(&pool, Some(uid), Some(probe_id)).await,
        "Jane Doe (jane@example.com)"
    );
    assert_eq!(declared_by(&pool, None, Some(probe_id)).await, "EU Probe");
    assert_eq!(declared_by(&pool, None, None).await, "OneUptime");

    // identified_at falls back to created_at when no timeline rows exist.
    let now = Utc::now();
    assert_eq!(
        identified_at(
            &pool,
            "IncidentStateTimeline",
            "incidentId",
            Uuid::new_v4(),
            Some(now)
        )
        .await,
        now
    );
    Ok(())
}
