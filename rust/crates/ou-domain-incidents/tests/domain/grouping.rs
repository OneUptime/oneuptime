//! What episode grouping goes by (src/grouping): the keys of the groups
//! (Server/Utils/Rules/EpisodeGroupingKey.ts), the texts of an episode, and the episode that keeps
//! a record out of another.

use crate::common::{at, episode, in_memory, TestResult, PROJ};
use chrono::Duration;
use ou_domain_incidents::grouping::{
    EpisodeGroupingKey as Key, EpisodeTemplateVariables, NamedAfter, FITTED_KEY_PREFIX,
};
use ou_domain_incidents::state::{EpisodeKind, EpisodeMemberRecord, ProjectRecord};

const SECRET: &str = "test-encryption-secret";

// ---------------------------------------------------------------------------
// EpisodeGroupingKey
// ---------------------------------------------------------------------------

#[test]
fn a_title_is_grouped_lower_cased_with_its_numbers_as_x() {
    assert_eq!(
        Key::normalize_title("Disk 91% Full on node-04"),
        "disk X% full on node-X"
    );
    assert_eq!(
        Key::get_title_part("Disk 91% Full on node-04"),
        "title:disk X% full on node-X"
    );
}

#[test]
fn a_private_title_is_grouped_by_its_keyed_hash() {
    // HMAC-SHA256(HMAC-SHA256(EncryptionSecret, label), "<projectId>:<normalized>").
    assert_eq!(
        Key::get_hashed_title_part(SECRET, PROJ, "Disk 91% Full on node-04"),
        "titleHmac:08b569f4bd4e14fc9ce4f31f4c7efb15d8bc2d264a82a5c24f58903f548a317f"
    );
    // hashTitle replaces every plain title part, and nothing in a key without one.
    let title = "Disk 91% Full on node-04";
    let plain = Key::get_title_part(title);
    let hashed = Key::get_hashed_title_part(SECRET, PROJ, title);
    assert_eq!(
        Key::hash_title(&format!("{plain}|{plain}"), SECRET, PROJ, title),
        format!("{hashed}|{hashed}")
    );
    assert_eq!(
        Key::hash_title("monitor:m1", SECRET, PROJ, title),
        "monitor:m1"
    );
}

#[test]
fn a_key_too_long_for_its_column_is_stored_as_its_hash() {
    let fits = "x".repeat(500);
    assert_eq!(Key::fit_to_column(&fits), fits);
    assert_eq!(
        Key::fit_to_column(&"x".repeat(501)),
        format!(
            "{FITTED_KEY_PREFIX}3ac31d30e2ef713a7d4803d2923982618af0bfb6488e67e2bcb9d0050f24d56a"
        )
    );
}

#[test]
fn a_key_is_measured_for_its_column_in_utf16_units() -> TestResult {
    // fitToColumn compares groupingKey.length, UTF-16 code units: 251 emoji are 502.
    let emoji = "\u{1F525}".repeat(251);
    assert_eq!(
        Key::fit_to_column(&emoji),
        format!(
            "{FITTED_KEY_PREFIX}939920cfa3e960a78c42c35c6997f3d9d661d5f8df88a00e1c6d957a4fd57d73"
        )
    );
    let fits = "\u{1F525}".repeat(250);
    assert_eq!(Key::fit_to_column(&fits), fits);
    Ok(())
}

#[test]
fn a_record_is_stored_by_one_key_and_found_by_both() {
    let title = "Disk 91% full";
    let raw = format!("rule:r|{}", Key::get_title_part(title));
    let hashed = Key::hash_title(&raw, SECRET, PROJ, title);
    let (public_key, public_lookups) = Key::keys_for_record(&raw, SECRET, PROJ, title, false);
    assert_eq!(public_key, raw);
    assert_eq!(public_lookups, vec![raw.clone(), hashed.clone()]);
    let (private_key, private_lookups) = Key::keys_for_record(&raw, SECRET, PROJ, title, true);
    assert_eq!(private_key, hashed);
    assert_eq!(private_lookups, public_lookups);
    // A key with no title is one key.
    let (key, lookups) = Key::keys_for_record("rule:r", SECRET, PROJ, title, true);
    assert_eq!(
        (key.as_str(), lookups),
        ("rule:r", vec!["rule:r".to_string()])
    );
}

#[test]
fn records_of_a_group_wait_under_the_hash_of_their_rule_and_key() {
    // SHA-256("<ruleId>:<rawGroupingKey>"): a key of any length fits VARCHAR(100).
    assert_eq!(
        Key::wait_key("rule-1", &format!("title:{}", "x".repeat(600))),
        "e82765683fb684e157959227f7e682cd40dc611efe8281da18d6bbc43380c892"
    );
}

// ---------------------------------------------------------------------------
// The texts of an episode
// ---------------------------------------------------------------------------

#[test]
fn a_template_says_of_a_private_record_only_that_it_is_private() {
    let private = NamedAfter {
        kind: EpisodeKind::Incident,
        title: "Secret thing 1",
        description: "Between us",
        is_private: true,
        monitor_name: "API Health",
        severity_name: "Critical",
    };
    assert_eq!(
        EpisodeTemplateVariables::prepare_template(
            "[{{incidentSeverity}}] {{monitorName}}: {{incidentTitle}} - {{incidentDescription}}",
            private,
        ),
        "[Critical] API Health: Private incident - Private incident"
    );
    assert_eq!(
        EpisodeTemplateVariables::prepare_template(
            "{{alertTitle}} - {{alertDescription}} ({{alertCount}})",
            NamedAfter {
                kind: EpisodeKind::Alert,
                ..private
            },
        ),
        "Private alert - Private alert ({{alertCount}})"
    );
}

#[test]
fn episode_template_variables_interpolate_literally_and_truncate_to_500_chars() {
    let outage = NamedAfter {
        kind: EpisodeKind::Incident,
        title: "Pay $& $1 outage",
        description: "Primary DB error",
        is_private: false,
        monitor_name: "API Health",
        severity_name: "Critical",
    };
    let prepared = EpisodeTemplateVariables::prepare_template(
        "[{{incidentSeverity}}] {{monitorName}}: {{incidentTitle}} ({{incidentCount}}) {{unknownVar}}",
        outage,
    );
    assert_eq!(
        prepared,
        "[Critical] API Health: Pay $& $1 outage ({{incidentCount}}) "
    );
    assert_eq!(
        EpisodeTemplateVariables::render_with_count(&prepared, EpisodeKind::Incident, 3),
        "[Critical] API Health: Pay $& $1 outage (3)"
    );

    let long_title = "a".repeat(520);
    let fitted = EpisodeTemplateVariables::fit_episode_title(&long_title);
    assert_eq!(fitted.chars().count(), 500);
    assert!(fitted.ends_with('…'));
}

// ---------------------------------------------------------------------------
// The episode that keeps a record out of another
// ---------------------------------------------------------------------------

/// The latest episode a record is in keeps it out of every other one where the project allows one
/// for each, and an episode that has the record takes it no second time in any project.
async fn an_episode_is_in_the_way_of_another_where_the_project_allows_one() -> TestResult {
    const RECORD: &str = "1a000000-0000-4000-8000-000000000001";
    const FREE: &str = "1a000000-0000-4000-8000-000000000002";
    const FIRST: &str = "e0000000-0000-4000-8000-000000000001";
    const LATEST: &str = "e0000000-0000-4000-8000-000000000002";
    const OTHER: &str = "e0000000-0000-4000-8000-000000000003";
    const KINDS: [EpisodeKind; 2] = [EpisodeKind::Incident, EpisodeKind::Alert];

    let (_, store, ..) = in_memory();
    let t0 = at(2026, 5, 1, 9, 0)?;
    let mut project = ProjectRecord::new(PROJ, "Prod");
    store.upsert_project(project.clone()).await?;
    for kind in KINDS {
        for id in [FIRST, LATEST, OTHER] {
            store.upsert_episode(episode(id, kind, t0)).await?;
        }
        // In two, from before the project allowed one.
        for (member, id, minutes) in [(1, FIRST, 0), (2, LATEST, 1)] {
            store
                .add_episode_member(EpisodeMemberRecord {
                    id: format!("3e000000-0000-4000-8000-00000000000{member}"),
                    project_id: PROJ.to_string(),
                    kind,
                    episode_id: id.to_string(),
                    record_id: RECORD.to_string(),
                    added_at: t0 + Duration::minutes(minutes),
                })
                .await?;
        }
    }

    // Each switch is about its own kind.
    for limited in [None, Some(EpisodeKind::Incident), Some(EpisodeKind::Alert)] {
        project.limit_incidents_to_one_episode = limited == Some(EpisodeKind::Incident);
        project.limit_alerts_to_one_episode = limited == Some(EpisodeKind::Alert);
        store.upsert_project(project.clone()).await?;
        for kind in KINDS {
            let latest = (limited == Some(kind)).then_some(LATEST);
            for (record, wanted, in_the_way) in [
                (RECORD, OTHER, latest),
                (RECORD, FIRST, Some(FIRST)),
                (RECORD, LATEST, Some(LATEST)),
                (FREE, OTHER, None),
            ] {
                let found = store
                    .episode_in_the_way(kind, PROJ, &record.to_uppercase(), wanted)
                    .await?;
                assert_eq!(
                    found.as_deref(),
                    in_the_way,
                    "{kind:?} {record} into {wanted}, one for each {limited:?}"
                );
            }
        }
    }
    Ok(())
}

ou_domain_incidents::twin_tests!(an_episode_is_in_the_way_of_another_where_the_project_allows_one,);
