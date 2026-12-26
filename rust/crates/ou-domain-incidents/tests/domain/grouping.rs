//! The episode grouping engine (src/grouping.rs): EpisodeGroupingKey
//! (Server/Utils/Rules/EpisodeGroupingKey.ts) and the engine around it.

use crate::common::{
    at, episode, in_memory, root, state, three_states, AnyError, TestResult, PROJ, ST_CREATED,
    ST_RES,
};
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::grouping::{
    EpisodeGroupingEngine as Engine, EpisodeGroupingKey as Key, EpisodeTemplateVariables,
    FlappingEvaluation, GroupableRecord, GroupingOutcome, GroupingRule, NamedAfter,
    FITTED_KEY_PREFIX,
};
use ou_domain_incidents::state::{
    DomainError, EpisodeKind, IncidentsDomainState, ProjectRecord, StateTimelineRecordKind as Kind,
};
use ou_domain_incidents::state_timeline::{StateTransitionRequest, StateTransitionSideEffects};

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

// ---------------------------------------------------------------------------
// Rules and keys
// ---------------------------------------------------------------------------

fn rule(id: &str, priority: i32) -> GroupingRule {
    GroupingRule {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        name: format!("Rule {priority}"),
        priority,
        is_enabled: true,
        match_severity_ids: Vec::new(),
        match_monitor_ids: Vec::new(),
        group_by_monitor: false,
        group_by_severity: false,
        group_by_title: true,
        group_by_labels: false,
        group_by_services: false,
        group_by_affected_resource: false,
        group_by_series_fingerprint: false,
        time_window_minutes: None,
        minimum_count: 1,
        reopen_window_minutes: None,
        inactivity_timeout_minutes: None,
        resolve_delay_minutes: None,
        flapping_reopen_threshold: None,
        flapping_window_minutes: None,
        episode_title_template: None,
        episode_description_template: None,
    }
}

fn record(id: &str, title: &str, created_at: DateTime<Utc>) -> GroupableRecord {
    GroupableRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        kind: EpisodeKind::Incident,
        title: title.to_string(),
        description: None,
        is_private: false,
        monitor_id: None,
        monitor_name: None,
        severity_id: None,
        severity_name: None,
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        affected_resource_id: None,
        series_fingerprint: None,
        created_at,
    }
}

#[test]
fn a_key_names_the_rule_and_each_dimension_it_groups_by() -> TestResult {
    let t0 = at(2026, 5, 1, 9, 0)?;
    let mut every = rule("RULE-1", 1);
    every.group_by_monitor = true;
    every.group_by_severity = true;
    every.group_by_labels = true;
    every.group_by_services = true;
    every.group_by_affected_resource = true;
    every.group_by_series_fingerprint = true;
    let mut rec = record("i1", "CPU 91%", t0);
    rec.monitor_id = Some("M1".to_string());
    rec.severity_id = Some("S1".to_string());
    rec.label_ids = vec!["L2".to_string(), "l1".to_string(), "L1".to_string()];
    rec.service_ids = vec!["SVC-B".to_string(), "svc-a".to_string()];
    rec.affected_resource_id = Some("HOST-1".to_string());
    rec.series_fingerprint = Some("FP".to_string());
    assert_eq!(
        Engine::build_raw_grouping_key(&every, &rec),
        "rule:rule-1|monitor:m1|severity:s1|title:cpu X%|labels:l1,l2|services:svc-a,svc-b|resource:host-1|series:fp"
    );
    // A dimension the record lacks is "none".
    let bare = record("i2", "CPU 91%", t0);
    assert_eq!(
        Engine::build_raw_grouping_key(&every, &bare),
        "rule:rule-1|monitor:none|severity:none|title:cpu X%|labels:|services:|resource:none|series:none"
    );
    let mut nothing = rule("r", 1);
    nothing.group_by_title = false;
    assert_eq!(Engine::build_raw_grouping_key(&nothing, &bare), "rule:r");
    Ok(())
}

#[test]
fn a_rule_matches_an_enabled_records_severity_and_monitor() -> TestResult {
    let t0 = at(2026, 5, 1, 9, 0)?;
    let mut rec = record("i1", "CPU", t0);
    let mut by_both = rule("r", 1);
    by_both.match_severity_ids = vec!["S1".to_string()];
    by_both.match_monitor_ids = vec!["M1".to_string()];
    // No severity, then the wrong one.
    assert!(!Engine::rule_matches(&by_both, &rec));
    rec.severity_id = Some("s2".to_string());
    assert!(!Engine::rule_matches(&by_both, &rec));
    // The severity, but no monitor, then the wrong one.
    rec.severity_id = Some("s1".to_string());
    assert!(!Engine::rule_matches(&by_both, &rec));
    rec.monitor_id = Some("m2".to_string());
    assert!(!Engine::rule_matches(&by_both, &rec));
    rec.monitor_id = Some("m1".to_string());
    assert!(Engine::rule_matches(&by_both, &rec));
    by_both.is_enabled = false;
    assert!(!Engine::rule_matches(&by_both, &rec));
    Ok(())
}

// ---------------------------------------------------------------------------
// Flapping and auto-resolve
// ---------------------------------------------------------------------------

#[test]
fn an_episode_flaps_when_it_reopens_often_enough_inside_the_window() -> TestResult {
    let now = at(2026, 5, 1, 9, 0)?;
    let reopens = [
        now - Duration::minutes(61),
        now - Duration::minutes(60),
        now - Duration::minutes(1),
    ];
    assert_eq!(
        Engine::evaluate_episode_flapping(&reopens, 2, 60, now),
        FlappingEvaluation {
            is_flapping: true,
            reopens_in_window: 2
        }
    );
    assert_eq!(
        Engine::evaluate_episode_flapping(&reopens, 3, 60, now),
        FlappingEvaluation {
            is_flapping: false,
            reopens_in_window: 2
        }
    );
    // No threshold or no window: never flapping.
    let never = FlappingEvaluation {
        is_flapping: false,
        reopens_in_window: 0,
    };
    assert_eq!(
        Engine::evaluate_episode_flapping(&reopens, 0, 60, now),
        never
    );
    assert_eq!(
        Engine::evaluate_episode_flapping(&reopens, 2, 0, now),
        never
    );
    Ok(())
}

#[test]
fn an_episode_resolves_itself_when_quiet_or_once_its_members_are_resolved() -> TestResult {
    let t0 = at(2026, 5, 1, 9, 0)?;
    let m = Duration::minutes;
    let ep = episode("e1", EpisodeKind::Incident, t0);
    let mut quiet = rule("r", 1);
    quiet.inactivity_timeout_minutes = Some(30);
    assert!(!Engine::should_auto_resolve_episode(
        &ep,
        &quiet,
        None,
        t0 + m(29)
    ));
    assert!(Engine::should_auto_resolve_episode(
        &ep,
        &quiet,
        None,
        t0 + m(30)
    ));
    // No timeout, or one of 0, is none; members resolved resolve it after the delay.
    quiet.inactivity_timeout_minutes = None;
    assert!(!Engine::should_auto_resolve_episode(
        &ep,
        &quiet,
        None,
        t0 + m(999)
    ));
    quiet.inactivity_timeout_minutes = Some(0);
    quiet.resolve_delay_minutes = Some(5);
    assert!(!Engine::should_auto_resolve_episode(
        &ep,
        &quiet,
        None,
        t0 + m(999)
    ));
    assert!(!Engine::should_auto_resolve_episode(
        &ep,
        &quiet,
        Some(t0),
        t0 + m(4)
    ));
    assert!(Engine::should_auto_resolve_episode(
        &ep,
        &quiet,
        Some(t0),
        t0 + m(5)
    ));
    // A negative delay is none.
    quiet.resolve_delay_minutes = Some(-10);
    assert!(Engine::should_auto_resolve_episode(
        &ep,
        &quiet,
        Some(t0),
        t0
    ));
    // Resolved already: nothing to do.
    let mut done = ep.clone();
    done.resolved_at = Some(t0);
    assert!(!Engine::should_auto_resolve_episode(
        &done,
        &quiet,
        Some(t0),
        t0 + m(999)
    ));
    Ok(())
}

// ---------------------------------------------------------------------------
// Grouping records
// ---------------------------------------------------------------------------

async fn seeded(limit_to_one: bool) -> Result<ou_domain_incidents::testing::TwinBundle, AnyError> {
    let bundle = in_memory();
    let mut project = ProjectRecord::new(PROJ, "Prod");
    project.limit_incidents_to_one_episode = limit_to_one;
    project.limit_alerts_to_one_episode = limit_to_one;
    bundle.1.upsert_project(project).await?;
    for kind in [Kind::IncidentEpisode, Kind::AlertEpisode] {
        for s in three_states() {
            bundle.1.upsert_state(kind, s).await?;
        }
    }
    Ok(bundle)
}

fn created_episode(outcome: &GroupingOutcome) -> Result<String, AnyError> {
    match outcome {
        GroupingOutcome::CreatedEpisode { episode_id, .. } => Ok(episode_id.clone()),
        other => Err(format!("expected a new episode, got {other:?}").into()),
    }
}

// Ids as Node keeps them, UUIDs: the rules, records, episodes and memberships of the tests
// below, which run over Node's tables as well.
const R: &str = "7a000000-0000-4000-8000-000000000000";
const R1: &str = "7a000000-0000-4000-8000-000000000001";
const R2: &str = "7a000000-0000-4000-8000-000000000002";
const E_OTHER: &str = "e0000000-0000-4000-8000-0000000000ff";
const E1: &str = "e0000000-0000-4000-8000-000000000001";
const E2: &str = "e0000000-0000-4000-8000-000000000002";
const M1: &str = "3e000000-0000-4000-8000-000000000001";
const A1: &str = "a1000000-0000-4000-8000-000000000001";
const A2: &str = "a1000000-0000-4000-8000-000000000002";
const I1: &str = "1a000000-0000-4000-8000-000000000001";
const I2: &str = "1a000000-0000-4000-8000-000000000002";
const I3: &str = "1a000000-0000-4000-8000-000000000003";
const I4: &str = "1a000000-0000-4000-8000-000000000004";
const I9: &str = "1a000000-0000-4000-8000-000000000009";

async fn a_record_no_rule_matches_is_left_alone() -> TestResult {
    let (domain, ..) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    let mut off = rule(R, 1);
    off.is_enabled = false;
    assert_eq!(
        domain
            .grouping_engine
            .process_record(&[off], record(I1, "CPU", t0))
            .await?,
        GroupingOutcome::NoRuleMatched
    );
    Ok(())
}

async fn a_record_opens_an_episode_that_later_ones_join_inside_the_window() -> TestResult {
    let (domain, store, _, _, _, clock, _) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    clock.set(t0);
    let engine = &domain.grouping_engine;
    // The lower priority first; the second rule never applies.
    let rules = [rule(R2, 2), rule(R1, 1)];

    let first = engine
        .process_record(&rules, record(I1, "Disk 91% full", t0))
        .await?;
    assert_eq!(
        first,
        GroupingOutcome::CreatedEpisode {
            episode_id: created_episode(&first)?,
            rule_id: R1.to_string(),
            member_count: 1,
        }
    );
    let ep_id = created_episode(&first)?;
    let ep = store
        .get_episode(EpisodeKind::Incident, &ep_id)
        .await?
        .ok_or("episode")?;
    assert_eq!(ep.title, "Disk 91% full");
    assert_eq!(ep.episode_number_with_prefix, "IE-1");
    assert_eq!(ep.current_state_id, ST_CREATED);
    assert_eq!(ep.grouping_rule_id.as_deref(), Some(R1));
    assert_eq!(
        store
            .list_timeline_rows(Kind::IncidentEpisode, &ep_id)
            .await?
            .len(),
        1
    );

    // Same title shape 59 minutes later: joins, and the episode is active again now.
    clock.set(t0 + Duration::minutes(59));
    assert_eq!(
        engine
            .process_record(&rules, record(I2, "Disk 95% full", t0))
            .await?,
        GroupingOutcome::AddedToExistingEpisode {
            episode_id: ep_id.clone(),
            rule_id: R1.to_string()
        }
    );
    let ep = store
        .get_episode(EpisodeKind::Incident, &ep_id)
        .await?
        .ok_or("episode")?;
    assert_eq!(ep.last_activity_at, t0 + Duration::minutes(59));
    assert_eq!(
        store
            .list_members_of_episode(EpisodeKind::Incident, &ep_id)
            .await?
            .len(),
        2
    );

    // Quiet past the window (60 minutes by default): a new episode.
    clock.set(t0 + Duration::minutes(120));
    let later = engine
        .process_record(&rules, record(I3, "Disk 99% full", t0))
        .await?;
    assert_ne!(created_episode(&later)?, ep_id);
    Ok(())
}

async fn a_private_record_opens_an_episode_that_says_none_of_its_words() -> TestResult {
    let (domain, store, ..) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    let mut private = record(A1, "Secret thing 1", t0);
    private.kind = EpisodeKind::Alert;
    private.is_private = true;
    let outcome = domain
        .grouping_engine
        .process_record(&[rule(R, 1)], private)
        .await?;
    let ep = store
        .get_episode(EpisodeKind::Alert, &created_episode(&outcome)?)
        .await?
        .ok_or("episode")?;
    // Named after its rule, as the record has no monitor.
    assert_eq!((ep.title.as_str(), ep.description), ("Rule 1", None));
    assert_eq!(
        ep.grouping_key,
        Some(format!(
            "rule:{R}|{}",
            Key::get_hashed_title_part(SECRET, PROJ, "Secret thing 1")
        ))
    );
    Ok(())
}

#[test]
fn a_template_says_of_a_private_record_only_that_it_is_private() -> TestResult {
    let mut private = record(I1, "Secret thing 1", at(2026, 5, 1, 9, 0)?);
    private.is_private = true;
    private.description = Some("Between us".to_string());
    private.severity_name = Some("Critical".to_string());
    private.monitor_name = Some("API Health".to_string());
    assert_eq!(
        EpisodeTemplateVariables::prepare_template(
            "[{{incidentSeverity}}] {{monitorName}}: {{incidentTitle}} - {{incidentDescription}}",
            NamedAfter::from(&private),
        ),
        "[Critical] API Health: Private incident - Private incident"
    );
    private.kind = EpisodeKind::Alert;
    assert_eq!(
        EpisodeTemplateVariables::prepare_template(
            "{{alertTitle}} - {{alertDescription}} ({{alertCount}})",
            NamedAfter::from(&private),
        ),
        "Private alert - Private alert ({{alertCount}})"
    );
    Ok(())
}

async fn a_private_title_is_hashed_under_the_project_id_as_stored() -> TestResult {
    // Node hashes a private title under projectId.toString(), the id as the database
    // holds it, lower-cased; a record that names its project in capitals is in the same
    // project and the same group.
    let (domain, store, ..) = in_memory();
    let project = "abcdef01-0000-4000-8000-0000000000ab";
    store
        .upsert_project(ProjectRecord::new(project, "Prod"))
        .await?;
    // An alert episode opens in the project's created state, as Node's tables keep one.
    let mut created = state(
        "abcdef01-0000-4000-8000-0000000000cd",
        "Created",
        Some(1),
        true,
        false,
    );
    created.project_id = project.to_string();
    store.upsert_state(Kind::AlertEpisode, created).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    let engine = &domain.grouping_engine;
    let private = |id: &str, project_id: &str| {
        let mut rec = record(id, "Secret 1", t0);
        rec.project_id = project_id.to_string();
        rec.kind = EpisodeKind::Alert;
        rec.is_private = true;
        rec
    };
    let opened = created_episode(
        &engine
            .process_record(&[rule(R, 1)], private(A1, project))
            .await?,
    )?;
    let ep = store
        .get_episode(EpisodeKind::Alert, &opened)
        .await?
        .ok_or("episode")?;
    assert_eq!(
        ep.grouping_key,
        Some(format!(
            "rule:{R}|{}",
            Key::get_hashed_title_part(SECRET, project, "Secret 1")
        ))
    );
    assert_eq!(
        engine
            .process_record(&[rule(R, 1)], private(A2, &project.to_uppercase()))
            .await?,
        GroupingOutcome::AddedToExistingEpisode {
            episode_id: opened,
            rule_id: R.to_string()
        }
    );
    Ok(())
}

async fn a_record_waits_until_enough_like_it_arrive_inside_the_window() -> TestResult {
    let (domain, store, _, _, _, clock, _) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    clock.set(t0);
    let engine = &domain.grouping_engine;
    let mut pair = rule(R, 1);
    pair.minimum_count = 2;
    pair.time_window_minutes = Some(10);
    let waiting = GroupingOutcome::WaitingForMinimumCount {
        rule_id: R.to_string(),
        buffered_count: 1,
        minimum_count: 2,
    };
    assert_eq!(
        engine
            .process_record(std::slice::from_ref(&pair), record(I1, "CPU 1", t0))
            .await?,
        waiting
    );
    // The same record again is not a second one.
    assert_eq!(
        engine
            .process_record(
                std::slice::from_ref(&pair),
                record(&I1.to_uppercase(), "CPU 1", t0),
            )
            .await?,
        waiting
    );
    // Past the window the first has gone; the next waits alone.
    clock.set(t0 + Duration::minutes(11));
    assert_eq!(
        engine
            .process_record(std::slice::from_ref(&pair), record(I2, "CPU 2", t0))
            .await?,
        waiting
    );
    let outcome = engine
        .process_record(std::slice::from_ref(&pair), record(I3, "CPU 3", t0))
        .await?;
    assert_eq!(
        outcome,
        GroupingOutcome::CreatedEpisode {
            episode_id: created_episode(&outcome)?,
            rule_id: R.to_string(),
            member_count: 2,
        }
    );
    let members = store
        .list_members_of_episode(EpisodeKind::Incident, &created_episode(&outcome)?)
        .await?;
    let mut ids: Vec<String> = members.into_iter().map(|m| m.record_id).collect();
    ids.sort();
    assert_eq!(ids, vec![I2.to_string(), I3.to_string()]);
    // The group's lock is let go, and so is the group, once it opened its episode (#13875).
    assert_eq!(
        format!("{engine:?}"),
        "EpisodeGroupingEngine { active_group_locks: 0, buffered_groups: 0 }"
    );
    Ok(())
}

/// A group nobody added to while its records waited is let go as other records arrive, so
/// groups that never reach their count do not pile up (#13875).
async fn a_group_none_of_whose_records_waits_any_longer_is_let_go() -> TestResult {
    let (domain, _, _, _, _, clock, _) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    clock.set(t0);
    let engine = &domain.grouping_engine;
    let mut pair = rule(R, 1);
    pair.minimum_count = 2;
    pair.time_window_minutes = Some(10);
    let rules = std::slice::from_ref(&pair);
    let groups = |count: usize| {
        format!("EpisodeGroupingEngine {{ active_group_locks: 0, buffered_groups: {count} }}")
    };

    engine
        .process_record(rules, record(I1, "CPU 1", t0))
        .await?;
    // Its window's last moment: the first still waits.
    clock.set(t0 + Duration::minutes(10));
    engine
        .process_record(rules, record(I2, "Disk 1", t0))
        .await?;
    assert_eq!(format!("{engine:?}"), groups(2));

    // Past it, the first group is let go as the next record arrives.
    clock.set(t0 + Duration::minutes(10) + Duration::milliseconds(1));
    engine
        .process_record(rules, record(I3, "Memory 1", t0))
        .await?;
    assert_eq!(format!("{engine:?}"), groups(2));
    let outcome = engine
        .process_record(rules, record(I4, "Disk 2", t0))
        .await?;
    assert_eq!(
        outcome,
        GroupingOutcome::CreatedEpisode {
            episode_id: created_episode(&outcome)?,
            rule_id: R.to_string(),
            member_count: 2,
        }
    );
    assert_eq!(format!("{engine:?}"), groups(1));
    Ok(())
}

/// Moves an episode into the resolved state now, as a person resolving it does.
async fn resolve(domain: &IncidentsDomainState, kind: Kind, ep_id: &str) -> TestResult {
    domain
        .timeline_engine
        .transition_state(
            StateTransitionRequest {
                project_id: PROJ.to_string(),
                record_kind: kind,
                record_id: ep_id.to_string(),
                target_state_id: ST_RES.to_string(),
                starts_at: None,
                is_grouping_rule_reopen: false,
                side_effects: StateTransitionSideEffects::default(),
            },
            &root(),
        )
        .await?;
    Ok(())
}

async fn a_recently_resolved_episode_is_reopened_and_flaps_when_it_keeps_reopening() -> TestResult {
    let (domain, store, _, _, _, clock, _) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    clock.set(t0);
    let engine = &domain.grouping_engine;
    let mut reopening = rule(R, 1);
    reopening.time_window_minutes = Some(5);
    reopening.reopen_window_minutes = Some(30);
    reopening.flapping_reopen_threshold = Some(2);
    reopening.flapping_window_minutes = Some(60);

    let first = engine
        .process_record(std::slice::from_ref(&reopening), record(I1, "CPU", t0))
        .await?;
    let ep_id = created_episode(&first)?;
    for (n, id, minutes) in [(1, I2, 10), (2, I3, 20)] {
        // Resolved a minute before the next record comes.
        clock.set(t0 + Duration::minutes(minutes - 1));
        resolve(&domain, Kind::IncidentEpisode, &ep_id).await?;
        clock.set(t0 + Duration::minutes(minutes));
        let outcome = engine
            .process_record(std::slice::from_ref(&reopening), record(id, "CPU", t0))
            .await?;
        assert_eq!(
            outcome,
            GroupingOutcome::ReopenedEpisode {
                episode_id: ep_id.clone(),
                rule_id: R.to_string(),
                is_flapping: n == 2,
            }
        );
        let ep = store
            .get_episode(EpisodeKind::Incident, &ep_id)
            .await?
            .ok_or("episode")?;
        assert_eq!(ep.resolved_at, None);
        assert_eq!(ep.current_state_id, ST_CREATED);
        assert_eq!(ep.reopen_timestamps.len(), n);
    }
    // Resolved longer ago than the reopen window: a new episode.
    clock.set(t0 + Duration::minutes(21));
    resolve(&domain, Kind::IncidentEpisode, &ep_id).await?;
    clock.set(t0 + Duration::minutes(52));
    let outcome = engine
        .process_record(std::slice::from_ref(&reopening), record(I9, "CPU", t0))
        .await?;
    assert_ne!(created_episode(&outcome)?, ep_id);
    Ok(())
}

async fn an_alert_episode_is_reopened_into_its_own_created_state() -> TestResult {
    let (domain, store, _, _, _, clock, _) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    clock.set(t0);
    let engine = &domain.grouping_engine;
    let mut reopening = rule(R, 1);
    reopening.reopen_window_minutes = Some(30);
    let alert = |id: &str| {
        let mut rec = record(id, "CPU", t0);
        rec.kind = EpisodeKind::Alert;
        rec
    };
    let ep_id = created_episode(
        &engine
            .process_record(std::slice::from_ref(&reopening), alert(A1))
            .await?,
    )?;
    clock.set(t0 + Duration::minutes(5));
    resolve(&domain, Kind::AlertEpisode, &ep_id).await?;
    clock.set(t0 + Duration::minutes(6));
    assert_eq!(
        engine
            .process_record(std::slice::from_ref(&reopening), alert(A2))
            .await?,
        GroupingOutcome::ReopenedEpisode {
            episode_id: ep_id.clone(),
            rule_id: R.to_string(),
            is_flapping: false,
        }
    );
    let rows = store.list_timeline_rows(Kind::AlertEpisode, &ep_id).await?;
    let states: Vec<&str> = rows.iter().map(|r| r.state_id.as_str()).collect();
    assert_eq!(states, vec![ST_CREATED, ST_RES, ST_CREATED]);
    let ep = store
        .get_episode(EpisodeKind::Alert, &ep_id)
        .await?
        .ok_or("episode")?;
    assert_eq!(
        (ep.current_state_id.as_str(), ep.resolved_at),
        (ST_CREATED, None)
    );
    Ok(())
}

// In memory only: Node's tables keep no episode without a state.
#[tokio::test]
async fn an_episode_in_a_project_without_a_created_state_has_no_timeline() -> TestResult {
    let (domain, store, _, _, _, clock, _) = in_memory();
    store
        .upsert_project(ProjectRecord::new(PROJ, "Prod"))
        .await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    clock.set(t0);
    let engine = &domain.grouping_engine;
    let mut reopening = rule(R, 1);
    reopening.time_window_minutes = Some(5);
    reopening.reopen_window_minutes = Some(30);
    let outcome = engine
        .process_record(std::slice::from_ref(&reopening), record(I1, "CPU", t0))
        .await?;
    let ep_id = created_episode(&outcome)?;
    let mut ep = store
        .get_episode(EpisodeKind::Incident, &ep_id)
        .await?
        .ok_or("episode")?;
    assert_eq!(ep.current_state_id, "");
    assert!(store
        .list_timeline_rows(Kind::IncidentEpisode, &ep_id)
        .await?
        .is_empty());
    // Reopened, it stays without a state.
    ep.resolved_at = Some(t0);
    store.upsert_episode(ep).await?;
    clock.set(t0 + Duration::minutes(10));
    let reopened = engine
        .process_record(std::slice::from_ref(&reopening), record(I2, "CPU", t0))
        .await?;
    assert!(matches!(reopened, GroupingOutcome::ReopenedEpisode { .. }));
    let ep = store
        .get_episode(EpisodeKind::Incident, &ep_id)
        .await?
        .ok_or("episode")?;
    assert_eq!((ep.current_state_id.as_str(), ep.resolved_at), ("", None));
    Ok(())
}

async fn a_record_in_another_episode_joins_no_second_one_where_the_project_allows_one() -> TestResult
{
    let (domain, store, _, _, _, clock, _) = seeded(true).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    clock.set(t0);
    let engine = &domain.grouping_engine;
    let refusal = Err(DomainError::RecordInAnotherEpisode(
        "This incident is already in another episode, and this project allows each incident in only one episode.".to_string(),
    ));
    let mut by_cpu = rule(R, 1);
    by_cpu.reopen_window_minutes = Some(30);
    let first = engine
        .process_record(std::slice::from_ref(&by_cpu), record(I1, "CPU", t0))
        .await?;
    let cpu_episode = created_episode(&first)?;
    // i1 opens nothing new, by another title...
    assert_eq!(
        engine
            .process_record(std::slice::from_ref(&by_cpu), record(I1, "Disk", t0))
            .await,
        refusal
    );
    // ... joins no other active episode ...
    let disk = engine
        .process_record(std::slice::from_ref(&by_cpu), record(I2, "Disk", t0))
        .await?;
    let disk_episode = created_episode(&disk)?;
    assert_eq!(
        engine
            .process_record(std::slice::from_ref(&by_cpu), record(I1, "Disk", t0))
            .await,
        refusal
    );
    // ... and reopens no other resolved one.
    let mut ep = store
        .get_episode(EpisodeKind::Incident, &disk_episode)
        .await?
        .ok_or("episode")?;
    ep.resolved_at = Some(t0);
    store.upsert_episode(ep).await?;
    assert_eq!(
        engine
            .process_record(std::slice::from_ref(&by_cpu), record(I1, "Disk", t0))
            .await,
        refusal
    );
    // Its own episode it joins again; an alert's refusal names alerts.
    engine
        .assert_single_membership(PROJ, EpisodeKind::Incident, I1, &cpu_episode)
        .await?;
    let mut alert = record(A1, "CPU", t0);
    alert.kind = EpisodeKind::Alert;
    let alert_episode = created_episode(
        &engine
            .process_record(std::slice::from_ref(&by_cpu), alert)
            .await?,
    )?;
    assert_eq!(
        engine
            .assert_single_membership(PROJ, EpisodeKind::Alert, A1, E_OTHER)
            .await,
        Err(DomainError::RecordInAnotherEpisode(
            "This alert is already in another episode, and this project allows each alert in only one episode.".to_string(),
        ))
    );
    assert_ne!(alert_episode, cpu_episode);
    Ok(())
}

async fn a_record_may_be_in_many_episodes_unless_the_project_says_otherwise() -> TestResult {
    let (domain, store, ..) = seeded(false).await?;
    let t0 = at(2026, 5, 1, 9, 0)?;
    let engine = &domain.grouping_engine;
    engine
        .process_record(&[rule(R, 1)], record(I1, "CPU", t0))
        .await?;
    engine
        .assert_single_membership(PROJ, EpisodeKind::Incident, I1, E_OTHER)
        .await?;
    // With no project to ask, nothing is refused.
    let (bare, bare_store, ..) = in_memory();
    bare_store
        .add_episode_member(ou_domain_incidents::state::EpisodeMemberRecord {
            id: M1.to_string(),
            project_id: PROJ.to_string(),
            kind: EpisodeKind::Incident,
            episode_id: E1.to_string(),
            record_id: I1.to_string(),
            added_at: t0,
        })
        .await?;
    bare.grouping_engine
        .assert_single_membership(PROJ, EpisodeKind::Incident, I1, E2)
        .await?;
    assert!(store.get_project(PROJ).await?.is_some());
    Ok(())
}

#[test]
fn episode_template_variables_interpolate_literally_and_truncate_to_500_chars() {
    let t0 = Utc::now();
    let mut rec = record(I1, "Pay $& $1 outage", t0);
    rec.description = Some("Primary DB error".to_string());
    rec.severity_name = Some("Critical".to_string());
    rec.monitor_name = Some("API Health".to_string());

    let prepared = EpisodeTemplateVariables::prepare_template(
        "[{{incidentSeverity}}] {{monitorName}}: {{incidentTitle}} ({{incidentCount}}) {{unknownVar}}",
        NamedAfter::from(&rec),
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

ou_domain_incidents::twin_tests!(
    a_record_no_rule_matches_is_left_alone,
    a_record_opens_an_episode_that_later_ones_join_inside_the_window,
    a_private_record_opens_an_episode_that_says_none_of_its_words,
    a_private_title_is_hashed_under_the_project_id_as_stored,
    a_record_waits_until_enough_like_it_arrive_inside_the_window,
    a_group_none_of_whose_records_waits_any_longer_is_let_go,
    a_recently_resolved_episode_is_reopened_and_flaps_when_it_keeps_reopening,
    an_alert_episode_is_reopened_into_its_own_created_state,
    a_record_in_another_episode_joins_no_second_one_where_the_project_allows_one,
    a_record_may_be_in_many_episodes_unless_the_project_says_otherwise,
);
