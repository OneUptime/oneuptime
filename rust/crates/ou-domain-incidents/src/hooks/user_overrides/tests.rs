use super::access::may_change_global;
use super::scope::USER_OVERRIDE_ONE_SCOPE_REFUSAL;
use super::*;
use chrono::TimeZone;

fn at(hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 16, hour, minute, second)
        .single()
        .unwrap_or_default()
}

#[test]
fn an_edit_moves_no_time_of_an_override_over_nor_a_start_that_passed_nor_to_the_past() {
    let now = at(12, 0, 30);
    let under_way = (at(11, 0, 0), at(13, 0, 0));
    let later = (at(14, 0, 0), at(15, 0, 0));
    let over = (at(9, 0, 0), at(10, 0, 0));
    let change = |starts_at: Option<DateTime<Utc>>, ends_at: Option<DateTime<Utc>>| TimesChange {
        starts_at,
        ends_at,
    };
    assert_eq!(
        edit_refusal(over, change(None, Some(at(16, 0, 0))), now),
        Some(USER_OVERRIDE_ENDED_REFUSAL)
    );
    assert_eq!(
        edit_refusal(under_way, change(Some(at(12, 30, 0)), None), now),
        Some(USER_OVERRIDE_STARTED_REFUSAL)
    );
    // The start sent back within its minute is no move.
    assert_eq!(
        edit_refusal(under_way, change(Some(at(11, 0, 40)), None), now),
        None
    );
    assert_eq!(
        edit_refusal(later, change(Some(at(11, 59, 0)), None), now),
        Some(USER_OVERRIDE_START_IN_PAST_REFUSAL)
    );
    assert_eq!(
        edit_refusal(later, change(Some(at(12, 0, 0)), None), now),
        None
    );
    assert_eq!(
        edit_refusal(under_way, change(None, Some(at(11, 30, 0))), now),
        Some(USER_OVERRIDE_END_IN_PAST_REFUSAL)
    );
    assert_eq!(
        edit_refusal(under_way, change(None, Some(at(12, 0, 0))), now),
        None
    );
}

#[test]
fn only_new_time_can_make_an_overlap() {
    let saved = (at(10, 0, 0), at(12, 0, 0));
    assert!(!adds_time(saved, (at(10, 30, 0), at(11, 0, 0))));
    assert!(!adds_time(saved, saved));
    assert!(adds_time(saved, (at(9, 0, 0), at(12, 0, 0))));
    assert!(adds_time(saved, (at(10, 0, 0), at(13, 0, 0))));
    assert!(adds_time(saved, (at(13, 0, 0), at(14, 0, 0))));
    assert!(!adds_time(saved, (at(14, 0, 0), at(13, 0, 0))));
}

/// A row of the table, as `json` is one.
fn row(json: Value) -> PgRow {
    json.as_object().cloned().unwrap_or_default()
}

const SCHEDULE: &str = "66666666-6666-4666-8666-66666666666a";
const POLICY: &str = "44444444-4444-4444-8444-44444444444a";

#[test]
fn an_override_is_on_a_schedule_on_a_policy_or_everywhere() -> Result<(), DbError> {
    let on_schedule = Scope::Schedule(SCHEDULE.to_string());
    let on_policy = Scope::Policy(POLICY.to_string());
    let reference = |id: &str| json!({ "_id": id });
    for (written, scope) in [
        (
            json!({ "onCallDutyPolicyScheduleId": SCHEDULE.to_uppercase() }),
            &on_schedule,
        ),
        (
            json!({ "onCallDutyPolicySchedule": reference(SCHEDULE) }),
            &on_schedule,
        ),
        (
            json!({ "onCallDutyPolicyScheduleId": SCHEDULE, "onCallDutyPolicyId": null }),
            &on_schedule,
        ),
        (json!({ "onCallDutyPolicyId": POLICY }), &on_policy),
        (
            json!({ "onCallDutyPolicy": reference(POLICY), "onCallDutyPolicyScheduleId": null }),
            &on_policy,
        ),
        (
            json!({ "onCallDutyPolicyId": null, "onCallDutyPolicyScheduleId": null }),
            &Scope::Global,
        ),
        (json!({}), &Scope::Global),
    ] {
        assert_eq!(&scope_of_write(&row(written.clone()))?, scope, "{written}");
    }
    // Under any name of the two, both is refused.
    for (schedule, policy) in [
        ("onCallDutyPolicyScheduleId", "onCallDutyPolicyId"),
        ("onCallDutyPolicyScheduleId", "onCallDutyPolicy"),
        ("onCallDutyPolicySchedule", "onCallDutyPolicyId"),
        ("onCallDutyPolicySchedule", "onCallDutyPolicy"),
    ] {
        let both = row(json!({ schedule: SCHEDULE, policy: POLICY }));
        let refusal = scope_of_write(&both).err().map(|error| error.to_string());
        assert!(
            refusal
                .as_deref()
                .is_some_and(|said| said.contains(USER_OVERRIDE_ONE_SCOPE_REFUSAL)),
            "{schedule} and {policy}: {refusal:?}"
        );
    }

    // What each names itself by in a row, and what is read back of it.
    for scope in [&on_schedule, &on_policy, &Scope::Global] {
        let mut saved = row(json!({ "onCallDutyPolicyId": null }));
        if let Some((column, id)) = scope.columns() {
            saved.insert(column.to_string(), json!(id));
        }
        assert_eq!(&Scope::of_row(&saved), scope);
        assert_eq!(is_any_global(&[saved]), *scope == Scope::Global);
    }
    assert_eq!(on_schedule.schedule_id(), Some(SCHEDULE));
    assert_eq!(on_schedule.policy_id(), None);
    assert_eq!(on_policy.policy_id(), Some(POLICY));
    assert_eq!(on_policy.schedule_id(), None);
    assert!(!is_any_global(&[]));
    assert!(is_any_global(&[
        row(json!({ "onCallDutyPolicyScheduleId": SCHEDULE })),
        row(json!({})),
    ]));
    Ok(())
}

#[test]
fn a_feed_names_the_schedule_an_override_is_on_or_else_the_policy() {
    let person = md(&["Ada"], &[]);
    let rest = md(&["What changed."], &[]);
    let mut policy = ToldPolicy {
        policy_id: POLICY.to_string(),
        name: "Payments".to_string(),
        link: "https://oneuptime.example.com/policy".to_string(),
        schedule: None,
        overridden_schedules: Vec::new(),
    };
    let said = |policy: &ToldPolicy| feed_sentence("Changed **", &person, policy, rest.clone());
    assert_eq!(
        said(&policy).as_str(),
        "Changed **Ada** for the [On-Call Policy Payments](https://oneuptime.example.com/policy). What changed."
    );
    policy.overridden_schedules = vec!["Night".to_string(), "Secondary".to_string()];
    assert_eq!(
        said(&policy).as_str(),
        "Changed **Ada** for the [On-Call Policy Payments](https://oneuptime.example.com/policy). What changed. Their shifts on **Night, Secondary** follow the override on the schedule."
    );
    policy.overridden_schedules.clear();
    policy.schedule = Some((
        "Secondary".to_string(),
        "https://oneuptime.example.com/schedule".to_string(),
    ));
    assert_eq!(
        said(&policy).as_str(),
        "Changed **Ada** for the [On-Call Schedule Secondary](https://oneuptime.example.com/schedule). What changed."
    );
}

#[test]
fn a_global_override_takes_a_grant_over_the_whole_project() -> Result<(), DbError> {
    let project = "11111111-1111-4111-8111-111111111111";
    let props_with = |rows: Vec<UserPermission>| {
        let mut props =
            InteractionProps::for_user("22222222-2222-4222-8222-222222222222", Some(project));
        props.user_tenant_access_permission.insert(
            project.to_string(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };
    let wide = props_with(vec![UserPermission::allow(
        "CreateOnCallDutyPolicyUserOverride",
    )]);
    assert!(may_change_global(&wide, Write::Create)?);
    let mut labelled = UserPermission::allow("CreateOnCallDutyPolicyUserOverride");
    labelled.label_ids = vec!["33333333-3333-4333-8333-333333333333".to_string()];
    let narrow = props_with(vec![labelled]);
    assert!(!may_change_global(&narrow, Write::Create)?);
    assert_eq!(
        check_global_override_access(&narrow, Write::Delete),
        Err(DbError::NotAuthorized(
            GLOBAL_USER_OVERRIDE_DELETE_REFUSAL.to_string()
        ))
    );
    Ok(())
}
