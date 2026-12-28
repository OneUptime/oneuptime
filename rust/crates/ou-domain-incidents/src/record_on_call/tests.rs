use super::*;

#[test]
fn of_the_rules_that_page_a_policy_the_first_to_page_it_counts() {
    let hold = |minutes: i64, waits_for: WaitsFor| PagingHold {
        until: DateTime::<Utc>::UNIX_EPOCH + chrono::Duration::minutes(minutes),
        waits_for,
        timezone: None,
    };
    let hours = hold(120, WaitsFor::WorkingHours);
    let ai = hold(10, WaitsFor::OneUptimeAi);
    let [payments, database, web] = [1, 2, 3].map(Uuid::from_u128);

    let mut holds = PolicyHolds::default();
    holds.add_rule(&[payments, database], Some(&hours));
    holds.add_rule(&[payments], Some(&ai));
    assert_eq!(holds.of(&payments), Some(ai));
    assert_eq!(holds.of(&database), Some(hours.clone()));

    // One that pages right away comes before all others, also before those looked at later.
    holds.add_rule(&[payments], None);
    assert_eq!(holds.of(&payments), None);
    holds.add_rule(&[payments], Some(&hours));
    assert_eq!(holds.of(&payments), None);
    assert_eq!(holds.of(&web), None);
}

#[test]
fn record_on_call_spec_covers_all_four_real_record_kinds() {
    for kind in [
        TriggeredRecordKind::Incident,
        TriggeredRecordKind::Alert,
        TriggeredRecordKind::IncidentEpisode,
        TriggeredRecordKind::AlertEpisode,
    ] {
        assert!(RecordOnCallSpec::for_kind(kind).is_some());
    }
    assert!(RecordOnCallSpec::for_kind(TriggeredRecordKind::TestPage).is_none());
}
