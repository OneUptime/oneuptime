use super::*;
use chrono::{Timelike, Utc};
use uuid::Uuid;

#[test]
fn a_github_repository_is_named_from_its_address_however_written() {
    for (value, named) in [
        ("https://github.com/acme/api", Some(("acme", "api"))),
        ("https://github.com/acme/api.git", Some(("acme", "api"))),
        ("https://www.github.com/acme/api/", Some(("acme", "api"))),
        ("git@github.com:acme/api.git", Some(("acme", "api"))),
        ("ssh://git@github.com/acme/api", Some(("acme", "api"))),
        ("acme/api", Some(("acme", "api"))),
        (" acme/api.js ", Some(("acme", "api.js"))),
        ("https://gitlab.com/acme/api", None),
        ("acme", None),
        ("acme/api/extra", None),
        ("", None),
    ] {
        assert_eq!(
            parse_github_repository_name(value),
            named.map(|(owner, name)| (owner.to_string(), name.to_string())),
            "{value}"
        );
    }
}

#[test]
fn a_deploy_of_another_repository_is_no_deploy_of_the_fix() {
    let repository = ("Acme".to_string(), "API".to_string());
    assert!(is_same_repository(
        Some(&repository),
        Some("https://github.com/acme/api.git")
    ));
    assert!(!is_same_repository(Some(&repository), Some("acme/web")));
    // One it cannot name, or none named, may be it.
    assert!(is_same_repository(
        Some(&repository),
        Some("https://gitlab.example.com/acme/api")
    ));
    assert!(is_same_repository(Some(&repository), None));
    assert!(is_same_repository(None, Some("acme/web")));
}

#[test]
fn compare_answers_are_remembered_and_the_oldest_forgotten_past_the_cap() {
    let mut known = KnownCompares::default();
    for index in 0..=MAX_KNOWN_COMPARES {
        known.remember(&format!("key-{index}"), "ahead");
    }
    assert_eq!(known.len(), MAX_KNOWN_COMPARES);
    assert_eq!(known.get("key-0"), None);
    assert_eq!(known.get("key-1").as_deref(), Some("ahead"));
    known.remember("key-1", "");
    assert_eq!(known.get("key-1").as_deref(), Some(""));
    assert_eq!(known.len(), MAX_KNOWN_COMPARES);
}

#[test]
fn the_first_check_of_the_hour_is_the_first_quarter() {
    let at = |minute: u32| Utc::now().with_minute(minute).unwrap_or_default();
    assert!(is_first_check_of_the_hour(at(0)));
    assert!(is_first_check_of_the_hour(at(14)));
    assert!(!is_first_check_of_the_hour(at(15)));
    assert!(!is_first_check_of_the_hour(at(59)));
}

#[test]
fn a_compare_key_is_the_projects_own_and_reads_the_same_in_any_case() {
    let project = Uuid::from_u128(7);
    let key = compare_key(
        project,
        &("Acme".to_string(), "API".to_string()),
        "ABC1234",
        "def5678",
    );
    assert_eq!(key, format!("{project}:acme/api:abc1234...def5678"));
    assert_ne!(
        key,
        compare_key(
            Uuid::from_u128(8),
            &("Acme".to_string(), "API".to_string()),
            "ABC1234",
            "def5678"
        )
    );
}

#[test]
fn a_run_summary_says_what_was_left_and_why() {
    let report = VerifyReport {
        due: 5,
        checked: 2,
        failed: 1,
        not_checked_here: 1,
        stopped_at_deadline: true,
    };
    assert_eq!(
        report.summary(),
        "AIAgent:VerifyFixesInProduction: checked 2 of 5 merged fix pull request(s) not decided yet; 1 could not be checked and are checked again next time; 1 are watched with a check this server does not run yet, and are left as they are; out of time, the rest are checked next time."
    );
}
