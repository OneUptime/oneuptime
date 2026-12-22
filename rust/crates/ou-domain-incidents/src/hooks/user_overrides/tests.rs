use super::access::may_change_global;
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
