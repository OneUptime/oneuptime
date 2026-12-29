//! Which on-call schedules a caller's permissions reach: the timeline, the layers of a schedule
//! and a save of them find those that the list of schedules finds for the same caller, and a save
//! of one that is not theirs to change says what is missing. And of which policies they are told
//! whom they page.

use super::*;
use ou_db_pg::{
    find_table, relation_id, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
};

/// A schedule of the member's team, with no label.
const OURS: &str = "c1000002-0000-4000-8000-000000000001";
/// One of another team, with the label.
const PAYROLL: &str = "c1000002-0000-4000-8000-000000000002";
/// One nobody owns, with no label.
const SHARED: &str = "c1000002-0000-4000-8000-000000000003";
/// The ids of some of them.
type Schedules = &'static [&'static str];
const ALL: Schedules = &[OURS, PAYROLL, SHARED];

pub(super) const OUR_TEAM: &str = "a1000002-0000-4000-8000-000000000001";
pub(super) const THEIR_TEAM: &str = "a1000002-0000-4000-8000-000000000002";
pub(super) const LABEL: &str = "b1000002-0000-4000-8000-000000000001";

const READ_SCHEDULES: &str = "ReadProjectOnCallDutyPolicySchedule";
const READ_LAYERS: &str = "ReadOnCallDutyPolicyScheduleLayer";
const READ_OWNER_TEAMS: &str = "ReadOnCallDutyPolicyScheduleOwnerTeam";
/// What a caller who may not change every person's turn is refused with.
const TURNS: &str =
    "You do not have permission to change the turn order of this schedule's layers.";

fn allow(permission: &str) -> UserPermission {
    UserPermission::allow(permission)
}

/// `role`, held through the member's team, over what they or their team own.
pub(super) fn owned(role: &str) -> UserPermission {
    allow(role)
        .with_scope(PermissionScope::Owned)
        .with_team(OUR_TEAM, Some("Ours"))
}

/// The three schedules, in the order of their names. The member and the admin take a day each in
/// every one, the member first in their own team's.
async fn world_of_schedules() -> Result<World, Box<dyn std::error::Error>> {
    let w = world().await?;
    let start = t0() - Duration::hours(10);
    for (id, name, people, team, label) in [
        (OURS, "Alpha", [MEMBER, ADMIN], Some(OUR_TEAM), None),
        (
            PAYROLL,
            "Bravo",
            [ADMIN, MEMBER],
            Some(THEIR_TEAM),
            Some(LABEL),
        ),
        (SHARED, "Charlie", [ADMIN, MEMBER], None, None),
    ] {
        let people = (1..).zip(people);
        let layer = StoredScheduleLayer {
            id: Uuid::new_v4().to_string(),
            name: "Days".to_string(),
            order: 1,
            config: LayerConfig {
                start_date_time_of_layer: start,
                hand_off_time: start,
                rotation: RotationInterval::new(RotationUnit::Day, 1),
                restriction_times: RestrictionTimes::default(),
                timezone: Some("UTC".to_string()),
            },
            layer_users: people
                .map(|(order, person)| StoredScheduleLayerUser {
                    id: Uuid::new_v4().to_string(),
                    user_id: person.to_string(),
                    order,
                })
                .collect(),
            holiday_calendar_id: None,
        };
        w.store
            .upsert_schedule(OnCallScheduleRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                name: name.to_string(),
                timezone: Some("UTC".to_string()),
                layers: vec![layer],
                owner_team_ids: team.iter().map(ToString::to_string).collect(),
                label_ids: label.iter().map(ToString::to_string).collect(),
                ..OnCallScheduleRecord::default()
            })
            .await?;
    }
    Ok(w)
}

impl World {
    /// Has the member hold `permissions` in the project, and nothing else.
    pub(super) fn member_holds(
        &self,
        permissions: &[UserPermission],
    ) -> UserTenantAccessPermission {
        let access = UserTenantAccessPermission {
            permissions: permissions.to_vec(),
            is_sso_sign_in_awaited: false,
        };
        self.auth
            .set_user_tenant_permissions(MEMBER, PROJ, access.clone(), Vec::new());
        access
    }

    /// Makes `team` the only owner of `policy`.
    pub(super) async fn hand_policy_to(&self, policy: &str, team: &str) -> TestResult {
        let mut policy = self.store.get_policy(policy).await?.ok_or("gone")?;
        policy.owner_team_ids = vec![team.to_string()];
        self.store.upsert_policy(policy).await?;
        Ok(())
    }

    /// The schedules the member's timeline of the first two days of June shows.
    async fn timeline(&self) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        self.timeline_that("").await
    }

    /// Those of them that `narrowed` leaves, which follows the days in the address.
    async fn timeline_that(
        &self,
        narrowed: &str,
    ) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let days = "from=2026-06-01T00:00:00Z&to=2026-06-03T00:00:00Z";
        let uri = format!("/on-call-schedule-timeline?{days}{narrowed}");
        let (status, body) = self.get(&uri, Who::Member).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let schedules = body["schedules"].as_array().ok_or("no schedules")?;
        assert_eq!(body["totalScheduleCount"], schedules.len());
        Ok(schedules.clone())
    }

    /// The schedule's layers as they are stored, as a save that changes nothing.
    async fn unchanged(&self, schedule: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let stored = self.store.get_schedule(schedule).await?.ok_or("gone")?;
        Ok(unchanged_layers(&stored)?)
    }

    /// What the list of the project's schedules finds for the member with `access`, by name. The
    /// in-memory stores have no list.
    async fn listed(
        access: UserTenantAccessPermission,
    ) -> Result<Option<Vec<String>>, Box<dyn std::error::Error>> {
        let Some(pool) = ou_domain_incidents::testing::pool() else {
            return Ok(None);
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig::default(),
        );
        let props = InteractionProps {
            tenant_id: Some(PROJ.to_string()),
            user_id: Some(MEMBER.to_string()),
            user_tenant_access_permission: HashMap::from([(PROJ.to_string(), access)]),
            ..InteractionProps::default()
        };
        let object = |value: Value| value.as_object().cloned().unwrap_or_default();
        let found = service
            .find_by(
                find_table("OnCallDutyPolicySchedule").ok_or("no table")?,
                object(json!({ "projectId": PROJ })),
                Some(&object(json!({ "_id": true }))),
                Some(&object(json!({ "name": "ASC" }))),
                0,
                10,
                &props,
                false,
            )
            .await?;
        let ids = found.rows.iter().map(|row| relation_id::read(&row["_id"]));
        Ok(Some(ids.flatten().collect()))
    }
}

/// Every page about schedules finds the ones the list finds, whatever limits the caller's access;
/// and a save is let through where a change of the layer is.
async fn every_page_finds_the_schedules_the_list_finds() -> TestResult {
    let w = world_of_schedules().await?;
    let labelled = |role: &str, scope| allow(role).with_labels([LABEL]).with_scope(scope);
    let blocked = UserPermission::block(READ_SCHEDULES).with_labels([LABEL]);
    // What limits them, the schedules they find, and those they may change.
    let callers: [(&str, Vec<UserPermission>, Schedules, Schedules); 6] = [
        (
            "a member scoped to Owned",
            vec![owned("OnCallMember")],
            ALL,
            &[OURS],
        ),
        (
            "a member limited to a label",
            vec![labelled("OnCallMember", PermissionScope::Labels)],
            &[PAYROLL],
            &[PAYROLL],
        ),
        (
            "a member with a block on a label",
            vec![allow("ProjectMember"), blocked],
            &[OURS, SHARED],
            &[OURS, SHARED],
        ),
        // Project Admin reaches the whole project, whatever its row says besides.
        (
            "a Project Admin whose row has a label",
            vec![labelled("ProjectAdmin", PermissionScope::All)],
            ALL,
            ALL,
        ),
        (
            "a Project Admin scoped to Owned",
            vec![owned("ProjectAdmin")],
            ALL,
            ALL,
        ),
        (
            "a member who reads every schedule and changes their own",
            vec![allow("OnCallViewer"), owned("OnCallMember")],
            ALL,
            &[OURS],
        ),
    ];
    for (who, permissions, finds, changes) in callers {
        let access = w.member_holds(&permissions);
        if let Some(listed) = World::listed(access).await? {
            assert_eq!(listed, finds, "{who}: the list");
        }
        let shown = w.timeline().await?;
        let shown: Vec<_> = shown.iter().map(|shown| &shown["scheduleId"]).collect();
        assert_eq!(shown, finds, "{who}: the timeline");

        for schedule in ALL {
            let layers = format!("/on-call-duty-policy-schedule/{schedule}/layers");
            let save = format!("/on-call-duty-policy-schedule/{schedule}/save-layers");
            let unchanged = w.unchanged(schedule).await?;
            let read = w.get(&layers, Who::Member).await?;
            let saved = w.post(&save, Who::Member, unchanged.clone()).await?;
            let mut turned = unchanged.clone();
            let turns = turned["layers"][0]["users"].as_array_mut();
            turns.ok_or("no people")?.reverse();
            let (status, answer) = w.post(&save, Who::Member, turned).await?;
            if !finds.contains(schedule) {
                for (status, answer) in [read, saved, (status, answer)] {
                    assert_eq!(status, StatusCode::NOT_FOUND, "{who}: {answer}");
                    assert_eq!(message_of(&answer), "On-Call Schedule not found.");
                }
                continue;
            }
            assert_eq!(read, (StatusCode::OK, unchanged), "{who}: the layers");
            assert_eq!(saved.0, StatusCode::OK, "{who}: {}", saved.1);
            if changes.contains(schedule) {
                assert_eq!(status, StatusCode::OK, "{who}: {answer}");
                assert_eq!(answer["movedLayerUsers"], 2, "{who}");
            } else {
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{who}: {answer}");
                assert_eq!(message_of(&answer), TURNS, "{who}");
            }
        }
    }
    Ok(())
}

/// Somebody whose access is limited to what they own sees when it is their turn on the schedule
/// of another team.
async fn somebody_scoped_to_owned_sees_their_turns_on_another_teams_schedule() -> TestResult {
    let w = world_of_schedules().await?;
    w.member_holds(&[owned("OnCallMember")]);
    let shown = w.timeline().await?;
    let payroll = shown.iter().find(|shown| shown["scheduleId"] == PAYROLL);
    let payroll = payroll.ok_or("the schedule of the other team is not shown")?;
    assert_eq!(payroll["isCurrentUserOnRoster"], true, "{payroll}");
    let turns: Vec<_> = payroll["shifts"]
        .as_array()
        .ok_or("no shifts")?
        .iter()
        .map(|shift| (&shift["userId"], &shift["start"], &shift["end"]))
        .collect();
    let at = |day: i64| json!(iso_ms(t0() - Duration::hours(10) + Duration::days(day)));
    assert_eq!(
        turns,
        [
            (&json!(ADMIN), &at(0), &at(1)),
            (&json!(MEMBER), &at(1), &at(2)),
        ]
    );
    Ok(())
}

/// The layers are read as the list of layers reads them: those of a schedule with a label the
/// caller may not read the layers of are left out, and a save that knows nothing of them is no
/// save of the schedule as it is. The timeline, which is made of them, leaves out the schedule.
async fn layers_their_reader_may_not_read_are_left_out() -> TestResult {
    let w = world_of_schedules().await?;
    let blocked = UserPermission::block(READ_LAYERS).with_labels([LABEL]);
    w.member_holds(&[allow("ProjectMember"), blocked]);
    let shown = w.timeline().await?;
    let shown: Vec<_> = shown.iter().map(|shown| &shown["scheduleId"]).collect();
    assert_eq!(shown, [OURS, SHARED]);
    let uri = |id: &str, page: &str| format!("/on-call-duty-policy-schedule/{id}/{page}");

    let (status, read) = w.get(&uri(PAYROLL, "layers"), Who::Member).await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["layers"], json!([]));
    let (status, answer) = w
        .post(&uri(PAYROLL, "save-layers"), Who::Member, read)
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");

    let (status, read) = w.get(&uri(SHARED, "layers"), Who::Member).await?;
    assert_eq!((status, read), (StatusCode::OK, w.unchanged(SHARED).await?));
    Ok(())
}

/// The timeline names the teams that own a schedule, and finds the schedules of a team, as the
/// list of their owners does: not those of a schedule whose owners the caller may not read.
async fn the_timeline_names_the_owners_that_the_list_of_owners_finds() -> TestResult {
    let w = world_of_schedules().await?;
    for (id, name) in [(OUR_TEAM, "Ours"), (THEIR_TEAM, "Theirs")] {
        w.store
            .upsert_team(TeamRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                name: name.to_string(),
                member_user_ids: Vec::new(),
                created_at: t0(),
            })
            .await?;
    }
    let blocked = UserPermission::block(READ_OWNER_TEAMS).with_labels([LABEL]);
    let whole = vec![allow("ProjectMember")];
    let narrowed = vec![allow("ProjectMember"), blocked];
    for (permissions, of_payroll) in [(whole, &[THEIR_TEAM][..]), (narrowed, &[][..])] {
        w.member_holds(&permissions);
        let shown = w.timeline().await?;
        let owners: Vec<_> = shown.iter().map(|shown| &shown["ownerTeamIds"]).collect();
        assert_eq!(
            owners,
            [&json!([OUR_TEAM]), &json!(of_payroll), &json!([])],
            "{shown:?}"
        );
        for (team, schedules) in [(OUR_TEAM, 1), (THEIR_TEAM, of_payroll.len())] {
            let of_team = w.timeline_that(&format!("&teamId={team}")).await?;
            assert_eq!(of_team.len(), schedules, "{team}: {of_team:?}");
        }
    }
    Ok(())
}

/// Whom a policy pages, and what each of them has still to set up, is told to whoever may read
/// the policy, also while the answer to somebody else is kept. To anybody else, it is as if there
/// were no such policy.
async fn the_readiness_of_a_policy_is_for_those_who_may_read_the_policy() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[ADMIN]).await?;
    w.readiness(ADMIN).await?;
    let uri = format!("/on-call-readiness/policy/{POLICY}");
    let (status, told) = w.get(&uri, Who::Admin).await?;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(told["users"][0]["userId"], ADMIN);

    for (permission, owner, is_told) in [
        (allow("ProjectMember"), THEIR_TEAM, true),
        (owned("OnCallMember"), OUR_TEAM, true),
        (owned("OnCallMember"), THEIR_TEAM, false),
        (allow(READ_SCHEDULES), OUR_TEAM, false),
    ] {
        w.hand_policy_to(POLICY, owner).await?;
        let who = format!("{} of a policy of {owner}", permission.permission);
        w.member_holds(&[permission]);
        for asked in [uri.clone(), format!("{uri}?refresh=true")] {
            let (status, answer) = w.get(&asked, Who::Member).await?;
            if is_told {
                assert_eq!((status, &answer), (StatusCode::OK, &told), "{who}");
            } else {
                assert_eq!(status, StatusCode::NOT_FOUND, "{who}: {answer}");
                assert_eq!(message_of(&answer), "On-call duty policy not found.");
            }
        }
    }
    Ok(())
}

ou_domain_incidents::twin_tests!(
    every_page_finds_the_schedules_the_list_finds,
    somebody_scoped_to_owned_sees_their_turns_on_another_teams_schedule,
    layers_their_reader_may_not_read_are_left_out,
    the_timeline_names_the_owners_that_the_list_of_owners_finds,
    the_readiness_of_a_policy_is_for_those_who_may_read_the_policy,
);
