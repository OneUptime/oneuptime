//! StateMoveUtil, the delete rules, the private-record filter, number prefixes
//! and the StateTimelineEngine (src/state_timeline.rs).

use crate::common::{
    api_key_in, at, episode, in_memory, incident, root, state, three_states, user_in, with_rows,
    TestResult, PROJ, ST_ACK, ST_CLOSED, ST_CREATED, ST_RES, TEAM_1, TEAM_2, USER_A, USER_B,
};
use chrono::Duration;
use ou_db_pg::{InteractionProps, PermissionScope, UserPermission, UserType};
use ou_domain_incidents::state::{
    DomainError, EpisodeKind, IncidentsStore, NumberKind, NumberSequenceConfig, PrivacyScope,
    ProjectRecord, StateTimelineRecordKind as Kind, StateTimelineRow,
};
use ou_domain_incidents::state_timeline::{
    can_access_related_record, decide_state_row_delete, only_state_delete_message,
    NumberPrefixProblem, NumberPrefixUtil, StateMoveList, StateMoveState, StateMoveUtil,
    StateRowDeleteEffect, StateTimelineEngine, StateTransitionRequest, StateTransitionSideEffects,
};
use std::sync::Arc;

const ALL_KINDS: [Kind; 5] = [
    Kind::Incident,
    Kind::Alert,
    Kind::IncidentEpisode,
    Kind::AlertEpisode,
    Kind::ScheduledMaintenance,
];

fn moved(id: &str, name: &str, order: Option<i32>) -> StateMoveState {
    StateMoveState {
        id: id.to_string(),
        name: name.to_string(),
        order,
    }
}

// ---------------------------------------------------------------------------
// StateMoveUtil (Utils/StateMove.ts)
// ---------------------------------------------------------------------------

#[test]
fn each_record_walks_down_the_list_of_its_kind() {
    assert_eq!(
        StateMoveUtil::get_list(Kind::Incident),
        StateMoveList::IncidentState
    );
    assert_eq!(
        StateMoveUtil::get_list(Kind::IncidentEpisode),
        StateMoveList::IncidentState
    );
    assert_eq!(
        StateMoveUtil::get_list(Kind::Alert),
        StateMoveList::AlertState
    );
    assert_eq!(
        StateMoveUtil::get_list(Kind::AlertEpisode),
        StateMoveList::AlertState
    );
    assert_eq!(
        StateMoveUtil::get_list(Kind::ScheduledMaintenance),
        StateMoveList::ScheduledMaintenanceState
    );
}

#[test]
fn a_move_back_up_the_list_is_refused_in_the_words_of_its_record() {
    let resolved = moved(ST_RES, "Resolved", Some(3));
    let created = moved(ST_CREATED, "Created", Some(1));
    let refusal =
        |kind: Kind| StateMoveUtil::get_move_refusal(kind, Some(&resolved), &created, None, false);
    assert_eq!(
        refusal(Kind::Incident).as_deref(),
        Some("Incident cannot transition to Created state from Resolved state because Created is before Resolved in the order of incident states.")
    );
    assert_eq!(
        refusal(Kind::Alert).as_deref(),
        Some("Alert cannot transition to Created state from Resolved state because Created is before Resolved in the order of alert states.")
    );
    assert_eq!(
        refusal(Kind::IncidentEpisode).as_deref(),
        Some("Episode cannot transition to Created state from Resolved state because Created is before Resolved in the order of incident states.")
    );
    assert_eq!(
        refusal(Kind::AlertEpisode).as_deref(),
        Some("Episode cannot transition to Created state from Resolved state because Created is before Resolved in the order of alert states.")
    );
    assert_eq!(
        refusal(Kind::ScheduledMaintenance).as_deref(),
        Some("Scheduled Maintenance cannot transition to Created state from Resolved state because Created is before Resolved in the order of scheduled maintenance states.")
    );

    // Two states at the same place are not after each other: refused too.
    let level = moved(ST_ACK, "Level", Some(3));
    assert!(
        StateMoveUtil::get_move_refusal(Kind::Alert, Some(&resolved), &level, None, false)
            .is_some()
    );
    // A grouping rule's reopen may go back up.
    assert_eq!(
        StateMoveUtil::get_move_refusal(Kind::Alert, Some(&resolved), &created, None, true),
        None
    );
}

#[test]
fn the_same_state_twice_is_refused_whatever_its_case_or_spacing() {
    let ack = moved(ST_ACK, "Acknowledged", Some(2));
    let same = moved(
        &format!("  {}  ", ST_ACK.to_uppercase()),
        "Acknowledged",
        Some(2),
    );
    assert_eq!(
        StateMoveUtil::get_move_refusal(Kind::ScheduledMaintenance, Some(&ack), &same, None, true)
            .as_deref(),
        Some("Scheduled Maintenance state cannot be same as previous state.")
    );
    // Before anything else: even a grouping rule's reopen does not repeat a state.
    assert_eq!(
        StateMoveUtil::get_move_refusal(Kind::AlertEpisode, Some(&ack), &ack, None, true)
            .as_deref(),
        Some("Episode state cannot be same as previous state.")
    );
}

#[test]
fn a_backdated_state_may_not_repeat_the_state_after_it() {
    let ack = moved(ST_ACK, "Acknowledged", Some(2));
    assert_eq!(
        StateMoveUtil::get_move_refusal(
            Kind::Incident,
            None,
            &ack,
            Some(&format!(" {} ", ST_ACK.to_uppercase())),
            false
        )
        .as_deref(),
        Some("Incident state cannot be same as next state.")
    );
    // A blank next state is no next state.
    assert_eq!(
        StateMoveUtil::get_move_refusal(Kind::Incident, None, &ack, Some("   "), false),
        None
    );
    assert_eq!(
        StateMoveUtil::get_move_refusal(Kind::Incident, None, &ack, Some(ST_RES), false),
        None
    );
}

#[test]
fn a_state_without_a_place_is_neither_before_nor_after_another() {
    let placed = moved(ST_ACK, "Acknowledged", Some(2));
    let unplaced = moved(ST_RES, "Custom", None);
    assert_eq!(StateMoveUtil::is_after(&unplaced, &placed), None);
    assert_eq!(StateMoveUtil::is_after(&placed, &unplaced), None);
    assert_eq!(
        StateMoveUtil::is_after(&placed, &moved(ST_CREATED, "C", Some(1))),
        Some(true)
    );
    assert_eq!(
        StateMoveUtil::get_move_refusal(Kind::Incident, Some(&placed), &unplaced, None, false),
        None
    );
}

#[test]
fn which_moves_are_allowed_from_a_state() {
    let states = three_states();
    // No target: nothing to move to.
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_CREATED),
        "  "
    ));
    // No current state (or a blank one): any state.
    assert!(StateMoveUtil::is_move_allowed(&states, None, ST_CREATED));
    assert!(StateMoveUtil::is_move_allowed(
        &states,
        Some("   "),
        ST_CREATED
    ));
    // Forward only, never to itself.
    assert!(StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_CREATED),
        ST_RES
    ));
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_RES),
        ST_ACK
    ));
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(&ST_ACK.to_uppercase()),
        &format!(" {ST_ACK} ")
    ));
    // A state the list does not hold has no place: it may be moved to and from.
    let unknown = "c9999999-9999-4999-8999-999999999999";
    assert!(StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_RES),
        unknown
    ));
    assert!(StateMoveUtil::is_move_allowed(
        &states,
        Some(unknown),
        ST_CREATED
    ));
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(unknown),
        unknown
    ));

    let from_created: Vec<String> = StateMoveUtil::get_states_to_move_to(&states, Some(ST_CREATED))
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(from_created, vec![ST_ACK.to_string(), ST_RES.to_string()]);
    assert!(StateMoveUtil::get_states_to_move_to(&states, Some(ST_RES)).is_empty());
    assert_eq!(StateMoveUtil::get_states_to_move_to(&states, None).len(), 3);
}

// ---------------------------------------------------------------------------
// Deleting one row (Utils/StateTimeline/StateTimelineRowDelete.ts)
// ---------------------------------------------------------------------------

#[test]
fn the_only_state_refusal_names_the_record() {
    assert_eq!(
        only_state_delete_message(Kind::Incident),
        "The incident's only state can't be deleted: an incident always has a state. To change it, add a new state."
    );
    assert_eq!(
        only_state_delete_message(Kind::Alert),
        "The alert's only state can't be deleted: an alert always has a state. To change it, add a new state."
    );
    assert_eq!(
        only_state_delete_message(Kind::ScheduledMaintenance),
        "The event's only state can't be deleted: a maintenance event always has a state. To change it, add a new state."
    );
    for kind in [Kind::IncidentEpisode, Kind::AlertEpisode] {
        assert_eq!(
            only_state_delete_message(kind),
            "The episode's only state can't be deleted: an episode always has a state. To change it, add a new state."
        );
    }
    assert_eq!(
        decide_state_row_delete(false, false),
        StateRowDeleteEffect::OnlyState
    );
    assert_eq!(
        decide_state_row_delete(false, true),
        StateRowDeleteEffect::NothingMoves
    );
    assert_eq!(
        decide_state_row_delete(true, false),
        StateRowDeleteEffect::PreviousIsCurrentAgain
    );
    assert_eq!(
        decide_state_row_delete(true, true),
        StateRowDeleteEffect::PreviousTakesOver
    );
}

// ---------------------------------------------------------------------------
// Private records (PrivacyFilterUtil.canReadPrivateRecordWithOwners)
// ---------------------------------------------------------------------------

fn private_owned_by(users: &[&str], teams: &[&str]) -> PrivacyScope {
    PrivacyScope {
        is_private: true,
        owner_user_ids: users.iter().map(|u| u.to_string()).collect(),
        owner_team_ids: teams.iter().map(|t| t.to_string()).collect(),
    }
}

#[test]
fn a_record_that_is_not_private_is_read_by_anyone() {
    let public = PrivacyScope::default();
    assert!(can_access_related_record(
        &public,
        PROJ,
        &InteractionProps::public(),
        &[]
    ));
}

#[test]
fn a_private_record_is_read_by_root_admins_and_project_owners() {
    let private = private_owned_by(&[USER_B], &[]);
    assert!(can_access_related_record(&private, PROJ, &root(), &[]));
    assert!(can_access_related_record(
        &private,
        PROJ,
        &InteractionProps::master_admin(Some(USER_A)),
        &[]
    ));
    assert!(can_access_related_record(
        &private,
        PROJ,
        &user_in(USER_A, PROJ, &["ProjectAdmin"]),
        &[]
    ));
    assert!(can_access_related_record(
        &private,
        PROJ,
        &user_in(USER_A, PROJ, &["ProjectOwner"]),
        &[]
    ));
    // A member who is no owner of the record reads nothing of it.
    assert!(!can_access_related_record(
        &private,
        PROJ,
        &user_in(USER_A, PROJ, &["ProjectMember"]),
        &[]
    ));
}

#[test]
fn a_private_record_is_read_by_its_owners_and_the_members_of_its_teams() {
    let private = private_owned_by(&[&USER_B.to_uppercase()], &[&TEAM_1.to_uppercase()]);
    // An owner, whatever the case of the stored id.
    assert!(can_access_related_record(
        &private,
        PROJ,
        &user_in(USER_B, PROJ, &["ProjectMember"]),
        &[]
    ));
    // A member of an owner team.
    assert!(can_access_related_record(
        &private,
        PROJ,
        &user_in(USER_A, PROJ, &["ProjectMember"]),
        &[TEAM_2.to_string(), TEAM_1.to_string()]
    ));
    // Of other teams only.
    assert!(!can_access_related_record(
        &private,
        PROJ,
        &user_in(USER_A, PROJ, &["ProjectMember"]),
        &[TEAM_2.to_string()]
    ));
}

#[test]
fn only_a_project_wide_unblocked_owner_or_admin_grant_reads_every_private_record() {
    let private = private_owned_by(&[USER_B], &[]);
    // Node asks holdsAnyOf([ProjectOwner, ProjectAdmin], { projectWideOnly }):
    // a grant limited to some labels does not reach every private record ...
    let labelled = with_rows(
        user_in(USER_A, PROJ, &["ProjectMember"]),
        PROJ,
        vec![UserPermission::allow("ProjectAdmin")
            .with_labels(["0a0a0a0a-0000-4000-8000-000000000001"])
            .with_scope(PermissionScope::Labels)],
    );
    assert!(!can_access_related_record(&private, PROJ, &labelled, &[]));
    // ... and a block with no labels on either role takes the bypass away.
    let blocked = with_rows(
        user_in(USER_A, PROJ, &["ProjectOwner"]),
        PROJ,
        vec![UserPermission::block("ProjectAdmin")],
    );
    assert!(!can_access_related_record(&private, PROJ, &blocked, &[]));
}

#[test]
fn a_caller_that_is_no_person_reads_no_private_record_by_team() {
    let private = private_owned_by(&[], &[TEAM_1]);
    // A workflow's step acts as a project admin, but never reads a private record.
    let mut workflow = user_in(USER_A, PROJ, &["ProjectAdmin"]);
    workflow.user_type = UserType::Workflow;
    assert!(!can_access_related_record(
        &private,
        PROJ,
        &workflow,
        &[TEAM_1.to_string()]
    ));
    // An API key owns nothing and is on no team.
    let key = api_key_in(PROJ, &["ProjectMember"]);
    assert!(!can_access_related_record(
        &private,
        PROJ,
        &key,
        &[TEAM_1.to_string()]
    ));
}

#[test]
fn a_request_across_projects_reads_private_records_as_their_owner_only() {
    let private = private_owned_by(&[USER_B], &[]);
    let mut across = user_in(USER_A, PROJ, &["ProjectOwner"]);
    across.is_multi_tenant_request = true;
    assert!(!can_access_related_record(&private, PROJ, &across, &[]));
    let mut no_tenant = user_in(USER_A, PROJ, &["ProjectOwner"]);
    no_tenant.tenant_id = None;
    assert!(!can_access_related_record(&private, PROJ, &no_tenant, &[]));
}

// ---------------------------------------------------------------------------
// Number prefixes (Utils/Project/NumberPrefix.ts)
// ---------------------------------------------------------------------------

#[test]
fn what_is_wrong_with_a_prefix() {
    assert_eq!(NumberPrefixUtil::get_problem(None), None);
    assert_eq!(NumberPrefixUtil::get_problem(Some("   ")), None);
    assert_eq!(NumberPrefixUtil::get_problem(Some(" INC- ")), None);
    assert_eq!(NumberPrefixUtil::get_problem(Some("Ünïcødé_.:#/-")), None);
    assert_eq!(
        NumberPrefixUtil::get_problem(Some("ABCDEFGHIJKLMNOPQRSTU")),
        Some(NumberPrefixProblem::TooLong)
    );
    assert_eq!(
        NumberPrefixUtil::get_problem(Some("ABCDEFGHIJKLMNOPQRST")),
        None
    );
    assert_eq!(
        NumberPrefixUtil::get_problem(Some("IN C")),
        Some(NumberPrefixProblem::NotAllowedCharacter)
    );
    assert_eq!(
        NumberPrefixUtil::get_problem(Some("*INC*")),
        Some(NumberPrefixProblem::NotAllowedCharacter)
    );
    assert_eq!(
        NumberPrefixUtil::get_problem(Some("SEV1")),
        Some(NumberPrefixProblem::EndsWithDigit)
    );
    assert_eq!(
        NumberPrefixUtil::problem_message(NumberPrefixProblem::TooLong),
        "Use 20 characters or fewer."
    );
    assert_eq!(
        NumberPrefixUtil::problem_message(NumberPrefixProblem::NotAllowedCharacter),
        "Use only letters, numbers and - _ . / : # (no spaces)."
    );
    assert_eq!(
        NumberPrefixUtil::problem_message(NumberPrefixProblem::EndsWithDigit),
        "End with a letter or a symbol such as -. A digit at the end runs into the number: SEV1 would make SEV142."
    );
}

#[test]
fn the_prefix_to_store_is_trimmed_or_none() -> TestResult {
    assert_eq!(
        NumberPrefixUtil::normalize(None, "Incident Number Prefix")?,
        None
    );
    assert_eq!(
        NumberPrefixUtil::normalize(Some("   "), "Incident Number Prefix")?,
        None
    );
    assert_eq!(
        NumberPrefixUtil::normalize(Some("  INC- "), "Incident Number Prefix")?,
        Some("INC-".to_string())
    );
    assert_eq!(
        NumberPrefixUtil::normalize(Some("SEV1"), "Alert Number Prefix"),
        Err(DomainError::BadData(
            "Alert Number Prefix: End with a letter or a symbol such as -. A digit at the end runs into the number: SEV1 would make SEV142.".to_string()
        ))
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// StateTimelineEngine
// ---------------------------------------------------------------------------

fn request(
    kind: Kind,
    record: &str,
    target: &str,
    starts_at: Option<chrono::DateTime<chrono::Utc>>,
) -> StateTransitionRequest {
    StateTransitionRequest {
        project_id: PROJ.to_string(),
        record_kind: kind,
        record_id: record.to_string(),
        target_state_id: target.to_string(),
        starts_at,
        is_grouping_rule_reopen: false,
        side_effects: StateTransitionSideEffects::default(),
    }
}

const INC: &str = "d1111111-1111-4111-8111-111111111111";
const EP: &str = "f1111111-1111-4111-8111-111111111111";

async fn seeded_states(store: &dyn IncidentsStore, kind: Kind) -> TestResult {
    for s in three_states() {
        store.upsert_state(kind, s).await?;
    }
    Ok(())
}

async fn a_transition_to_a_state_the_project_does_not_have_is_refused() -> TestResult {
    let (domain, store, ..) = in_memory();
    seeded_states(store.as_ref(), Kind::Incident).await?;
    let missing = "c9999999-9999-4999-8999-999999999999";
    assert_eq!(
        domain
            .timeline_engine
            .transition_state(request(Kind::Incident, INC, missing, None), &root())
            .await,
        Err(DomainError::BadData(
            "Target state not found in project.".to_string()
        ))
    );
    Ok(())
}

async fn a_backdated_state_runs_up_to_the_one_after_it_and_leaves_the_current_state() -> TestResult
{
    let (domain, store, ..) = in_memory();
    seeded_states(store.as_ref(), Kind::Incident).await?;
    let t0 = at(2026, 6, 1, 10, 0)?;
    store.upsert_incident(incident(INC, t0)).await?;
    let engine = &domain.timeline_engine;

    let created = engine
        .transition_state(request(Kind::Incident, INC, ST_CREATED, Some(t0)), &root())
        .await?;
    let resolved_at = t0 + Duration::minutes(30);
    let resolved = engine
        .transition_state(
            request(Kind::Incident, INC, ST_RES, Some(resolved_at)),
            &root(),
        )
        .await?;
    assert!(resolved.is_resolved_state);
    assert_eq!(resolved.ends_at, None);

    // Acknowledged, backdated between the two.
    let acked_at = t0 + Duration::minutes(10);
    let acked = engine
        .transition_state(
            request(Kind::Incident, INC, ST_ACK, Some(acked_at)),
            &root(),
        )
        .await?;
    assert_eq!(acked.starts_at, acked_at);
    assert_eq!(acked.ends_at, Some(resolved_at));

    let rows = store.list_timeline_rows(Kind::Incident, INC).await?;
    let ids: Vec<&str> = rows.iter().map(|r| r.state_id.as_str()).collect();
    assert_eq!(ids, vec![ST_CREATED, ST_ACK, ST_RES]);
    assert_eq!(rows[0].id, created.id);
    assert_eq!(rows[0].ends_at, Some(acked_at));
    // The incident is still resolved: the backdated row is not the latest.
    let current = store.get_incident(INC).await?.ok_or("incident")?;
    assert_eq!(current.current_incident_state_id, ST_RES);

    // A backdated row may not repeat the state after it.
    assert_eq!(
        engine
            .transition_state(
                request(
                    Kind::Incident,
                    INC,
                    ST_RES,
                    Some(t0 + Duration::minutes(20))
                ),
                &root()
            )
            .await,
        Err(DomainError::BadData(
            "Incident state cannot be same as next state.".to_string()
        ))
    );
    Ok(())
}

async fn episode_resolved_at(
    store: &dyn IncidentsStore,
    kind: EpisodeKind,
) -> Result<(String, Option<chrono::DateTime<chrono::Utc>>), crate::common::AnyError> {
    let ep = store.get_episode(kind, EP).await?.ok_or("episode")?;
    Ok((ep.current_state_id, ep.resolved_at))
}

async fn an_episode_is_resolved_when_it_first_reaches_a_resolved_state() -> TestResult {
    let (domain, store, _, _, _, clock, _) = in_memory();
    for kind in [Kind::IncidentEpisode, Kind::AlertEpisode] {
        seeded_states(store.as_ref(), kind).await?;
        // Placed after the resolved state, unflagged: resolved too (ResolvedStateUtil).
        store
            .upsert_state(kind, state(ST_CLOSED, "Closed", Some(4), false, false))
            .await?;
    }
    let t0 = at(2026, 6, 1, 10, 0)?;
    let now = at(2026, 6, 2, 9, 0)?;
    store
        .upsert_episode(episode(EP, EpisodeKind::Incident, t0))
        .await?;
    store
        .upsert_episode(episode(EP, EpisodeKind::Alert, t0))
        .await?;
    let engine = &domain.timeline_engine;
    for (kind, episode_kind) in [
        (Kind::IncidentEpisode, EpisodeKind::Incident),
        (Kind::AlertEpisode, EpisodeKind::Alert),
    ] {
        clock.set(now);
        engine
            .transition_state(request(kind, EP, ST_CREATED, Some(t0)), &root())
            .await?;
        assert_eq!(
            episode_resolved_at(store.as_ref(), episode_kind).await?,
            (ST_CREATED.to_string(), None)
        );
        // Stamped with the time it is resolved at (getCurrentDate), not its row's start.
        engine
            .transition_state(
                request(kind, EP, ST_RES, Some(t0 + Duration::hours(1))),
                &root(),
            )
            .await?;
        assert_eq!(
            episode_resolved_at(store.as_ref(), episode_kind).await?,
            (ST_RES.to_string(), Some(now))
        );
        // Moving on from one resolved state to another keeps that time.
        clock.advance(Duration::hours(1));
        engine
            .transition_state(
                request(kind, EP, ST_CLOSED, Some(t0 + Duration::hours(2))),
                &root(),
            )
            .await?;
        assert_eq!(
            episode_resolved_at(store.as_ref(), episode_kind).await?,
            (ST_CLOSED.to_string(), Some(now))
        );
        // Reopened into a state that is not resolved: cleared.
        let mut reopen = request(kind, EP, ST_ACK, Some(t0 + Duration::hours(3)));
        reopen.is_grouping_rule_reopen = true;
        engine.transition_state(reopen, &root()).await?;
        assert_eq!(
            episode_resolved_at(store.as_ref(), episode_kind).await?,
            (ST_ACK.to_string(), None)
        );
    }
    Ok(())
}

async fn a_change_that_brings_a_root_cause_writes_it_to_the_incident() -> TestResult {
    let (domain, store, ..) = in_memory();
    seeded_states(store.as_ref(), Kind::Incident).await?;
    seeded_states(store.as_ref(), Kind::Alert).await?;
    let t0 = at(2026, 6, 1, 10, 0)?;
    store.upsert_incident(incident(INC, t0)).await?;
    let engine = &domain.timeline_engine;

    let mut with_cause = request(Kind::Incident, INC, ST_CREATED, Some(t0));
    with_cause.side_effects.written_root_cause = Some("A bad deploy.".to_string());
    engine.transition_state(with_cause, &root()).await?;
    let written = store.get_incident(INC).await?.ok_or("incident")?;
    assert_eq!(written.root_cause.as_deref(), Some("A bad deploy."));

    // An incident the store does not hold has nothing to write it to.
    let ghost = "d9999999-9999-4999-8999-999999999999";
    let mut ghost_change = request(Kind::Incident, ghost, ST_CREATED, Some(t0));
    ghost_change.side_effects.written_root_cause = Some("Unknown.".to_string());
    engine.transition_state(ghost_change, &root()).await?;
    assert!(store.get_incident(ghost).await?.is_none());

    // An alert has no root cause to write: the change is saved, nothing else.
    let mut alert_change = request(Kind::Alert, INC, ST_CREATED, Some(t0));
    alert_change.side_effects.written_root_cause = Some("Ignored.".to_string());
    engine.transition_state(alert_change, &root()).await?;
    assert_eq!(
        store
            .get_incident(INC)
            .await?
            .ok_or("incident")?
            .root_cause
            .as_deref(),
        Some("A bad deploy.")
    );
    Ok(())
}

async fn a_grouping_reopen_goes_back_up_the_list_only_for_the_server() -> TestResult {
    let (domain, store, ..) = in_memory();
    seeded_states(store.as_ref(), Kind::Incident).await?;
    let t0 = at(2026, 6, 1, 10, 0)?;
    let engine = &domain.timeline_engine;
    engine
        .transition_state(request(Kind::Incident, INC, ST_RES, Some(t0)), &root())
        .await?;
    let mut reopen = request(
        Kind::Incident,
        INC,
        ST_CREATED,
        Some(t0 + Duration::minutes(1)),
    );
    reopen.is_grouping_rule_reopen = true;
    // A person may not claim to be a grouping rule.
    let admin = user_in(USER_A, PROJ, &["ProjectAdmin"]);
    assert!(matches!(
        engine.transition_state(reopen.clone(), &admin).await,
        Err(DomainError::BadData(_))
    ));
    let reopened = engine.transition_state(reopen, &root()).await?;
    assert_eq!(reopened.state_id, ST_CREATED);
    Ok(())
}

#[test]
fn side_effects_are_checked_against_what_the_caller_holds() {
    let note = |private: bool, public: bool, cause: bool| StateTransitionSideEffects {
        private_note: private.then(|| "note".to_string()),
        public_note: public.then(|| "note".to_string()),
        written_root_cause: cause.then(|| "cause".to_string()),
    };
    let check = |kind: Kind, props: &InteractionProps, effects: &StateTransitionSideEffects| {
        StateTimelineEngine::assert_side_effect_permissions(kind, PROJ, props, effects)
    };

    // Root and master admins post anything.
    for kind in ALL_KINDS {
        assert_eq!(check(kind, &root(), &note(true, true, true)), Ok(()));
        assert_eq!(
            check(
                kind,
                &InteractionProps::master_admin(Some(USER_A)),
                &note(true, true, true)
            ),
            Ok(())
        );
        // A change that brings nothing needs nothing.
        assert_eq!(
            check(
                kind,
                &InteractionProps::public(),
                &note(false, false, false)
            ),
            Ok(())
        );
        // Owners and admins post everything.
        assert_eq!(
            check(
                kind,
                &user_in(USER_A, PROJ, &["ProjectOwner"]),
                &note(true, true, true)
            ),
            Ok(())
        );
    }

    let private_refusal = Err(DomainError::NotAuthorized(
        "You do not have permission to add an internal note with this state change.".to_string(),
    ));
    let public_refusal = Err(DomainError::NotAuthorized(
        "You do not have permission to add a public note with this state change.".to_string(),
    ));
    let cause_refusal = Err(DomainError::NotAuthorized(
        "You do not have permission to update the root cause with this state change.".to_string(),
    ));
    // Each side effect is asked of the list its own model gives, and only where
    // the record kind takes it.
    let nobody = user_in(USER_A, PROJ, &["ProjectUser"]);
    let takes = |kind: Kind| match kind {
        Kind::Incident => (true, true, true),
        Kind::Alert => (true, false, true),
        Kind::IncidentEpisode | Kind::AlertEpisode => (true, false, false),
        Kind::ScheduledMaintenance => (false, true, false),
    };
    for kind in ALL_KINDS {
        let (private, public, cause) = takes(kind);
        let expect = |taken: bool, refusal: &Result<(), DomainError>| {
            if taken {
                refusal.clone()
            } else {
                Ok(())
            }
        };
        assert_eq!(
            check(kind, &nobody, &note(true, false, false)),
            expect(private, &private_refusal)
        );
        assert_eq!(
            check(kind, &nobody, &note(false, true, false)),
            expect(public, &public_refusal)
        );
        assert_eq!(
            check(kind, &nobody, &note(false, false, true)),
            expect(cause, &cause_refusal)
        );
        // A project member posts every note and writes a root cause (the models' lists).
        assert_eq!(
            check(
                kind,
                &user_in(USER_A, PROJ, &["ProjectMember"]),
                &note(true, true, true)
            ),
            Ok(())
        );
    }

    // Each kind's own permissions.
    let incident = user_in(
        USER_A,
        PROJ,
        &[
            "CreateIncidentInternalNote",
            "CreateIncidentPublicNote",
            "EditProjectIncident",
        ],
    );
    assert_eq!(
        check(Kind::Incident, &incident, &note(true, true, true)),
        Ok(())
    );
    assert_eq!(
        check(Kind::IncidentEpisode, &incident, &note(true, false, false)),
        private_refusal
    );
    let incident_episode = user_in(USER_A, PROJ, &["CreateIncidentEpisodeInternalNote"]);
    assert_eq!(
        check(
            Kind::IncidentEpisode,
            &incident_episode,
            &note(true, true, true)
        ),
        Ok(())
    );
    let alert = user_in(USER_A, PROJ, &["CreateAlertInternalNote", "EditAlert"]);
    assert_eq!(check(Kind::Alert, &alert, &note(true, true, true)), Ok(()));
    assert_eq!(
        check(Kind::Incident, &alert, &note(false, false, true)),
        cause_refusal
    );
    let alert_episode = user_in(USER_A, PROJ, &["AlertMember"]);
    assert_eq!(
        check(Kind::AlertEpisode, &alert_episode, &note(true, true, true)),
        Ok(())
    );
    let maintenance = user_in(USER_A, PROJ, &["CreateScheduledMaintenancePublicNote"]);
    assert_eq!(
        check(
            Kind::ScheduledMaintenance,
            &maintenance,
            &note(true, true, true)
        ),
        Ok(())
    );
    assert_eq!(
        check(
            Kind::Incident,
            &user_in(USER_A, PROJ, &["IncidentMember"]),
            &note(true, true, true)
        ),
        Ok(())
    );
}

async fn a_refused_side_effect_stops_the_change_before_anything_is_written() -> TestResult {
    let (domain, store, ..) = in_memory();
    seeded_states(store.as_ref(), Kind::Incident).await?;
    let mut change = request(Kind::Incident, INC, ST_CREATED, None);
    change.side_effects.public_note = Some("We are on it.".to_string());
    assert!(matches!(
        domain
            .timeline_engine
            .transition_state(change, &user_in(USER_A, PROJ, &["ProjectUser"]))
            .await,
        Err(DomainError::NotAuthorized(_))
    ));
    assert!(store
        .list_timeline_rows(Kind::Incident, INC)
        .await?
        .is_empty());
    Ok(())
}

async fn deleting_rows_keeps_the_record_in_a_known_state() -> TestResult {
    let (domain, store, ..) = in_memory();
    seeded_states(store.as_ref(), Kind::IncidentEpisode).await?;
    let t0 = at(2026, 6, 1, 10, 0)?;
    store
        .upsert_episode(episode(EP, EpisodeKind::Incident, t0))
        .await?;
    let engine = &domain.timeline_engine;
    let kind = Kind::IncidentEpisode;
    let created = engine
        .transition_state(request(kind, EP, ST_CREATED, Some(t0)), &root())
        .await?;
    let acked = engine
        .transition_state(
            request(kind, EP, ST_ACK, Some(t0 + Duration::minutes(10))),
            &root(),
        )
        .await?;
    let resolved = engine
        .transition_state(
            request(kind, EP, ST_RES, Some(t0 + Duration::minutes(20))),
            &root(),
        )
        .await?;

    assert_eq!(
        engine
            .delete_timeline_row(kind, EP, "0000dead-0000-4000-8000-000000000000")
            .await,
        Err(DomainError::NotFound(
            "State timeline row not found.".to_string()
        ))
    );

    // The middle row: the one before runs on to the start of the one after.
    assert_eq!(
        engine
            .delete_timeline_row(kind, EP, &acked.id.to_uppercase())
            .await?,
        StateRowDeleteEffect::PreviousTakesOver
    );
    let rows = store.list_timeline_rows(kind, EP).await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].ends_at, Some(resolved.starts_at));

    // The newest row: the one before is the current state again, unresolved.
    assert_eq!(
        engine.delete_timeline_row(kind, EP, &resolved.id).await?,
        StateRowDeleteEffect::PreviousIsCurrentAgain
    );
    let rows = store.list_timeline_rows(kind, EP).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ends_at, None);
    let ep = store
        .get_episode(EpisodeKind::Incident, EP)
        .await?
        .ok_or("episode")?;
    assert_eq!(
        (ep.current_state_id.as_str(), ep.resolved_at),
        (ST_CREATED, None)
    );

    // The only row left is never deleted.
    assert_eq!(
        engine.delete_timeline_row(kind, EP, &created.id).await,
        Err(DomainError::BadData(
            only_state_delete_message(kind).to_string()
        ))
    );

    // The oldest row: nothing else moves.
    engine
        .transition_state(
            request(kind, EP, ST_RES, Some(t0 + Duration::minutes(30))),
            &root(),
        )
        .await?;
    assert_eq!(
        engine.delete_timeline_row(kind, EP, &created.id).await?,
        StateRowDeleteEffect::NothingMoves
    );
    let rows = store.list_timeline_rows(kind, EP).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state_id, ST_RES);
    Ok(())
}

async fn deleting_a_row_leaves_an_episode_where_its_latest_row_puts_it() -> TestResult {
    let (domain, store, _, _, _, clock, _) = in_memory();
    let kind = Kind::AlertEpisode;
    store
        .upsert_state(kind, state(ST_CLOSED, "Closed", Some(4), false, true))
        .await?;
    seeded_states(store.as_ref(), kind).await?;
    let t0 = at(2026, 6, 1, 10, 0)?;
    let now = at(2026, 6, 3, 8, 0)?;
    clock.set(now);
    store
        .upsert_episode(episode(EP, EpisodeKind::Alert, t0))
        .await?;
    let engine = &domain.timeline_engine;
    engine
        .transition_state(request(kind, EP, ST_RES, Some(t0)), &root())
        .await?;
    let closed = engine
        .transition_state(
            request(kind, EP, ST_CLOSED, Some(t0 + Duration::minutes(5))),
            &root(),
        )
        .await?;
    // Still resolved once the newest row is gone: it keeps the time it was resolved at.
    engine.delete_timeline_row(kind, EP, &closed.id).await?;
    assert_eq!(
        episode_resolved_at(store.as_ref(), EpisodeKind::Alert).await?,
        (ST_RES.to_string(), Some(now))
    );

    // A reopen undone by deleting it: resolved again, at the time its latest row started.
    let mut reopen = request(kind, EP, ST_CREATED, Some(t0 + Duration::minutes(10)));
    reopen.is_grouping_rule_reopen = true;
    let reopened = engine.transition_state(reopen, &root()).await?;
    assert_eq!(
        episode_resolved_at(store.as_ref(), EpisodeKind::Alert).await?,
        (ST_CREATED.to_string(), None)
    );
    engine.delete_timeline_row(kind, EP, &reopened.id).await?;
    assert_eq!(
        episode_resolved_at(store.as_ref(), EpisodeKind::Alert).await?,
        (ST_RES.to_string(), Some(t0))
    );
    Ok(())
}

async fn a_clean_up_deletes_what_is_over_and_always_keeps_the_current_row() -> TestResult {
    let (domain, store, ..) = in_memory();
    seeded_states(store.as_ref(), Kind::Incident).await?;
    let t0 = at(2026, 1, 1, 0, 0)?;
    let engine = &domain.timeline_engine;
    let kind = Kind::Incident;

    // Nothing to clean on a record with one row, or none.
    assert_eq!(engine.purge_rows_older_than(kind, INC, t0).await?, 0);
    engine
        .transition_state(request(kind, INC, ST_CREATED, Some(t0)), &root())
        .await?;
    assert_eq!(
        engine
            .purge_rows_older_than(kind, INC, t0 + Duration::days(365))
            .await?,
        0
    );

    engine
        .transition_state(
            request(kind, INC, ST_ACK, Some(t0 + Duration::days(10))),
            &root(),
        )
        .await?;
    engine
        .transition_state(
            request(kind, INC, ST_RES, Some(t0 + Duration::days(20))),
            &root(),
        )
        .await?;
    // A cut-off before the first row ended deletes nothing.
    assert_eq!(
        engine
            .purge_rows_older_than(kind, INC, t0 + Duration::days(5))
            .await?,
        0
    );
    // A row is over when it ended at or before the cut-off.
    assert_eq!(
        engine
            .purge_rows_older_than(kind, INC, t0 + Duration::days(10))
            .await?,
        1
    );
    // Long after: everything but the current row.
    assert_eq!(
        engine
            .purge_rows_older_than(kind, INC, t0 + Duration::days(400))
            .await?,
        1
    );
    let rows = store.list_timeline_rows(kind, INC).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state_id, ST_RES);
    Ok(())
}

async fn a_row_without_an_end_is_over_from_its_start() -> TestResult {
    // Rows written before endsAt was chained: the clean-up reads their start.
    let (domain, store, ..) = in_memory();
    let t0 = at(2026, 1, 1, 0, 0)?;
    let row = |id: &str, state_id: &str, starts| StateTimelineRow {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        record_kind: Kind::Alert,
        record_id: INC.to_string(),
        state_id: state_id.to_string(),
        state_name: String::new(),
        is_created_state: false,
        is_resolved_state: false,
        starts_at: starts,
        ends_at: None,
        deleted_at: None,
    };
    store
        .save_timeline_row(row("0000000a-0000-4000-8000-000000000001", ST_CREATED, t0))
        .await?;
    store
        .save_timeline_row(row(
            "0000000a-0000-4000-8000-000000000002",
            ST_ACK,
            t0 + Duration::days(1),
        ))
        .await?;
    assert_eq!(
        domain
            .timeline_engine
            .purge_rows_older_than(Kind::Alert, INC, t0)
            .await?,
        1
    );
    Ok(())
}

/// A record's lock is kept while it is held, and let go after: the locks of the records a
/// server has touched do not pile up (#13875).
async fn the_engine_holds_no_lock_for_a_record_nobody_is_changing() -> TestResult {
    let (domain, store, ..) = in_memory();
    let engine = StateTimelineEngine::new(store.clone(), domain.clock.clone());
    assert_eq!(
        format!("{engine:?}"),
        "StateTimelineEngine { active_locks: 0 }"
    );
    engine
        .purge_rows_older_than(Kind::Incident, INC, at(2026, 1, 1, 0, 0)?)
        .await?;
    engine
        .purge_rows_older_than(Kind::Alert, INC, at(2026, 1, 1, 0, 0)?)
        .await?;
    engine
        .purge_rows_older_than(Kind::Alert, &INC.to_uppercase(), at(2026, 1, 1, 0, 0)?)
        .await?;
    assert_eq!(
        format!("{engine:?}"),
        "StateTimelineEngine { active_locks: 0 }"
    );
    let _ = Arc::clone(&store);
    Ok(())
}
#[test]
fn a_number_is_its_prefix_as_stored_then_the_number() {
    assert_eq!(NumberPrefixUtil::format_number(Some("INC-"), 42), "INC-42");
    assert_eq!(NumberPrefixUtil::format_number(None, 42), "#42");
    assert_eq!(NumberPrefixUtil::format_number(Some(""), 7), "#7");
    // NumberPrefixUtil.formatNumber uses the prefix as stored, untrimmed.
    assert_eq!(
        NumberPrefixUtil::format_number(Some(" SEV- "), 3),
        " SEV- 3"
    );
    assert_eq!(NumberPrefixUtil::format_number(Some(" "), 3), " 3");
}

async fn numbers_are_taken_one_after_another_from_where_the_project_starts() -> TestResult {
    let (domain, store, ..) = in_memory();
    // A project that is not there has no numbers to give.
    assert_eq!(
        domain
            .timeline_engine
            .take_next_number(PROJ, NumberKind::Incident)
            .await,
        Err(DomainError::NotFound("Project not found.".to_string()))
    );

    let mut project = ProjectRecord::new(PROJ, "Prod");
    project.sequences.insert(
        NumberKind::Alert,
        NumberSequenceConfig {
            counter: 7,
            starts_at: Some(3),
            prefix: Some(String::new()),
        },
    );
    project.sequences.remove(&NumberKind::SecurityCase);
    store.upsert_project(project).await?;

    let first = domain
        .timeline_engine
        .take_next_number(PROJ, NumberKind::Incident)
        .await?;
    assert_eq!(first.counter, 1);
    assert_eq!(first.prefix.as_deref(), Some("INC-"));
    assert_eq!(first.number_with_prefix, "INC-1");

    // A start below the counter is passed already; an empty prefix is none.
    let alert = domain
        .timeline_engine
        .take_next_number(PROJ, NumberKind::Alert)
        .await?;
    assert_eq!(alert.counter, 8);
    assert_eq!(alert.prefix, None);
    assert_eq!(alert.number_with_prefix, "#8");

    // A kind the project has no counter for starts one at 1, with no prefix.
    let case = domain
        .timeline_engine
        .take_next_number(PROJ, NumberKind::SecurityCase)
        .await?;
    assert_eq!(
        (case.counter, case.prefix, case.number_with_prefix.as_str()),
        (1, None, "#1")
    );
    Ok(())
}
#[test]
fn a_prefix_is_measured_and_trimmed_as_javascript_does() -> TestResult {
    // `prefix.length` counts UTF-16 units: a letter outside the Basic
    // Multilingual Plane counts two, so eleven of them are 22, too long.
    let astral = "\u{1D400}".repeat(11);
    assert_eq!(
        NumberPrefixUtil::get_problem(Some(&astral)),
        Some(NumberPrefixProblem::TooLong)
    );
    assert_eq!(
        NumberPrefixUtil::get_problem(Some(&"\u{1D400}".repeat(10))),
        None
    );
    // String.prototype.trim takes off a byte order mark ...
    assert_eq!(NumberPrefixUtil::get_problem(Some("\u{FEFF}INC-")), None);
    assert_eq!(
        NumberPrefixUtil::normalize(Some("\u{FEFF}INC-\u{FEFF}"), "Incident Number Prefix")?,
        Some("INC-".to_string())
    );
    // ... but not a next-line control, which is no character a prefix may hold.
    assert_eq!(
        NumberPrefixUtil::get_problem(Some("INC-\u{85}")),
        Some(NumberPrefixProblem::NotAllowedCharacter)
    );
    Ok(())
}
#[test]
fn a_state_is_found_by_its_id_as_node_reads_it_trimmed_and_in_any_case() {
    // StateMove.ts compares ids trimmed and lower-cased on both sides, so a
    // state stored with spaces around its id keeps its place in the list.
    let mut states = three_states();
    for s in &mut states {
        s.id = format!(" {} ", s.id.to_uppercase());
    }
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_RES),
        ST_ACK
    ));
    assert!(!StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_ACK),
        ST_CREATED
    ));
    assert!(StateMoveUtil::is_move_allowed(
        &states,
        Some(ST_CREATED),
        ST_ACK
    ));
    assert_eq!(
        StateMoveUtil::get_states_to_move_to(&states, Some(ST_ACK)).len(),
        1
    );
}

ou_domain_incidents::twin_tests!(
    a_transition_to_a_state_the_project_does_not_have_is_refused,
    a_backdated_state_runs_up_to_the_one_after_it_and_leaves_the_current_state,
    an_episode_is_resolved_when_it_first_reaches_a_resolved_state,
    a_change_that_brings_a_root_cause_writes_it_to_the_incident,
    a_grouping_reopen_goes_back_up_the_list_only_for_the_server,
    a_refused_side_effect_stops_the_change_before_anything_is_written,
    deleting_rows_keeps_the_record_in_a_known_state,
    deleting_a_row_leaves_an_episode_where_its_latest_row_puts_it,
    a_clean_up_deletes_what_is_over_and_always_keeps_the_current_row,
    a_row_without_an_end_is_over_from_its_start,
    the_engine_holds_no_lock_for_a_record_nobody_is_changing,
    numbers_are_taken_one_after_another_from_where_the_project_starts,
);
