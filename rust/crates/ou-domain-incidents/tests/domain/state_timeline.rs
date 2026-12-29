//! StateMoveUtil, the delete rules, the private-record filter, number prefixes and what may be
//! sent with a change of state (src/state_timeline.rs).

use crate::common::{
    api_key_in, root, user_in, with_rows, PROJ, ST_ACK, ST_CLOSED, ST_CREATED, ST_RES, TEAM_1,
    TEAM_2, USER_A, USER_B,
};
use ou_db_pg::{InteractionProps, PermissionScope, UserPermission, UserType};
use ou_domain_incidents::state::{DomainError, PrivacyScope, StateTimelineRecordKind as Kind};
use ou_domain_incidents::state_timeline::{
    assert_side_effect_permissions, can_access_related_record, only_state_delete_message,
    NumberPrefixUtil, StateMoveState, StateMoveUtil, StateTransitionSideEffects,
};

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
    let again = moved(&format!(" {} ", ST_ACK.to_uppercase()), "", None);
    let refusal = |next: &StateMoveState| {
        StateMoveUtil::get_move_refusal(Kind::Incident, None, &ack, Some(next), false)
    };
    assert_eq!(
        refusal(&again).as_deref(),
        Some("Incident state cannot be same as next state.")
    );
    // A blank next state is no next state.
    assert_eq!(refusal(&moved("   ", "", None)), None);
    assert_eq!(refusal(&moved(ST_RES, "Resolved", Some(3))), None);
}

/// The state after a backdated one comes after it in the list, too, but for an episode that a
/// grouping rule opened again there.
#[test]
fn a_backdated_state_leads_on_to_the_state_after_it() {
    let created = moved(ST_CREATED, "Created", Some(1));
    let ack = moved(ST_ACK, "Acknowledged", Some(2));
    let resolved = moved(ST_RES, "Resolved", Some(3));
    let closed = moved(ST_CLOSED, "Closed", Some(4));
    let between =
        |kind: Kind, from: &StateMoveState, to: &StateMoveState, next: &StateMoveState| {
            StateMoveUtil::get_move_refusal(kind, Some(from), to, Some(next), false)
        };
    for (kind, subject, list) in [
        (Kind::Incident, "Incident", "incident states"),
        (Kind::Alert, "Alert", "alert states"),
        (Kind::IncidentEpisode, "Episode", "incident states"),
        (Kind::AlertEpisode, "Episode", "alert states"),
        (
            Kind::ScheduledMaintenance,
            "Scheduled Maintenance",
            "scheduled maintenance states",
        ),
    ] {
        let refusal = format!("{subject} cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of {list}.");
        assert_eq!(
            between(kind, &created, &resolved, &ack),
            Some(refusal.clone())
        );
        let first = StateMoveUtil::get_move_refusal(kind, None, &resolved, Some(&ack), false);
        assert_eq!(first, Some(refusal));
        assert_eq!(between(kind, &created, &ack, &resolved), None);
    }

    // Two states at the same place are not after each other.
    let level = moved(ST_CLOSED, "Level", Some(2));
    assert!(between(Kind::Alert, &created, &ack, &level).is_some());
    // One without a place is compared by its id alone.
    let unplaced = moved(ST_CLOSED, "", None);
    assert_eq!(between(Kind::Alert, &created, &ack, &unplaced), None);

    // Resolved, and opened again: what comes between the two goes on from the one before it.
    let reopened = |to: &StateMoveState| between(Kind::AlertEpisode, &resolved, to, &created);
    assert_eq!(reopened(&closed), None);
    assert!(reopened(&ack).is_some());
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
// What is sent with a change of state
// ---------------------------------------------------------------------------

#[test]
fn side_effects_are_checked_against_what_the_caller_holds() {
    let note = |private: bool, public: bool, cause: bool| StateTransitionSideEffects {
        private_note: private.then(|| "note".to_string()),
        legacy_internal_note: None,
        public_note: public.then(|| "note".to_string()),
        written_root_cause: cause.then(|| "cause".to_string()),
    };
    let check = |kind: Kind, props: &InteractionProps, effects: &StateTransitionSideEffects| {
        assert_side_effect_permissions(kind, PROJ, props, effects)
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
        Kind::Incident | Kind::IncidentEpisode => (true, true, true),
        Kind::Alert | Kind::AlertEpisode => (true, false, true),
        Kind::ScheduledMaintenance => (true, true, false),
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
    let incident_episode = user_in(
        USER_A,
        PROJ,
        &[
            "CreateIncidentEpisodeInternalNote",
            "CreateIncidentEpisodePublicNote",
            "EditIncidentEpisode",
        ],
    );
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
    let maintenance = user_in(
        USER_A,
        PROJ,
        &[
            "CreateScheduledMaintenanceInternalNote",
            "CreateScheduledMaintenancePublicNote",
        ],
    );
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

    // Legacy `internalNote` on Alert requires internal note permission and keeps exact indentation.
    let legacy_only = StateTransitionSideEffects {
        legacy_internal_note: Some("    code by internalNote".to_string()),
        ..StateTransitionSideEffects::default()
    };
    assert!(legacy_only.has_private_note());
    assert_eq!(
        legacy_only.private_notes(),
        vec!["    code by internalNote"]
    );
    assert!(assert_side_effect_permissions(
        Kind::Alert,
        PROJ,
        &user_in(USER_A, PROJ, &["CreateAlertStateTimeline"]),
        &legacy_only,
    )
    .is_err());
    assert_eq!(
        assert_side_effect_permissions(
            Kind::Alert,
            PROJ,
            &user_in(USER_A, PROJ, &["CreateAlertInternalNote"]),
            &legacy_only,
        ),
        Ok(())
    );
    let both = StateTransitionSideEffects {
        legacy_internal_note: Some("legacy".to_string()),
        private_note: Some("modern".to_string()),
        ..StateTransitionSideEffects::default()
    };
    assert_eq!(both.private_notes(), vec!["legacy", "modern"]);

    // Table-wide block permissions refuse the side effect even when an allow permission is held (#21653).
    let blocked_root_cause = with_rows(
        user_in(USER_A, PROJ, &[]),
        PROJ,
        vec![
            UserPermission::allow("EditProjectIncident"),
            UserPermission::block("EditProjectIncident"),
        ],
    );
    assert_eq!(
        check(
            Kind::Incident,
            &blocked_root_cause,
            &note(false, false, true)
        ),
        cause_refusal
    );
    let blocked_note = with_rows(
        user_in(USER_A, PROJ, &[]),
        PROJ,
        vec![
            UserPermission::allow("CreateIncidentInternalNote"),
            UserPermission::block("CreateIncidentInternalNote"),
        ],
    );
    assert_eq!(
        check(Kind::Incident, &blocked_note, &note(true, false, false)),
        private_refusal
    );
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
