use super::*;

#[test]
fn parses_skip_rules_and_oneuptime_comments() {
    let expr = "(ip.src in { 203.0.113.7 198.51.100.0/24 }) or ip.src eq 203.0.113.9 and not ip.src eq 203.0.113.10";
    assert_eq!(
        read_skip_rule_addresses(expr),
        vec!["203.0.113.7", "198.51.100.0/24", "203.0.113.9"]
    );
    // A rule may name a host in any script beside the addresses.
    let expr = "http.host eq \"İZMİR.example.com\" or ip.src eq 203.0.113.11 or not (ip.src in {203.0.113.12})";
    assert_eq!(read_skip_rule_addresses(expr), vec!["203.0.113.11"]);
    assert!(is_oneuptime_comment("OneUptime case CASE-12 until lifted"));
    assert!(is_oneuptime_comment(
        "OneUptime blocklist until 2026-11-21 10:00 UTC"
    ));
    assert!(!is_oneuptime_comment("Added manually by ops"));
    let pid = Uuid::new_v4();
    assert_eq!(
        read_list_project_id(&list_description(pid)),
        Some(pid.to_string().to_lowercase())
    );
}
