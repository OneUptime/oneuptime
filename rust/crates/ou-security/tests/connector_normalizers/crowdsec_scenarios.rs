//! What a CrowdSec scenario is (`CrowdSecScenarioReading.test.ts`, #11158): CrowdSec's own
//! scenarios as the Hub labels them, and anyone else's by its name. The severity of every CrowdSec
//! alert follows from this, and so does whether it opens a case at a connection's Open Cases From,
//! so the table is held to the Hub's labels and the name rules to the names the Hub's community
//! actually uses.

use ou_security::connector_normalizers::crowdsec_hub::{
    CROWDSEC_HUB_INDEX_COMMIT, CROWDSEC_HUB_SCENARIOS,
};
use ou_security::connector_normalizers::crowdsec_scenarios::{
    get_crowdsec_tactics, name_rules_compile, read_crowdsec_behavior_from_name,
    read_crowdsec_scenario, CrowdSecBehavior, CrowdSecScenarioReading,
};
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_security::mitre::resolve_mitre_technique_id;

const BEHAVIORS: [CrowdSecBehavior; 13] = [
    CrowdSecBehavior::Exploit,
    CrowdSecBehavior::PostExploitation,
    CrowdSecBehavior::BruteForce,
    CrowdSecBehavior::DenialOfService,
    CrowdSecBehavior::Fraud,
    CrowdSecBehavior::UnusualActivity,
    CrowdSecBehavior::Audit,
    CrowdSecBehavior::Scan,
    CrowdSecBehavior::Crawl,
    CrowdSecBehavior::Bot,
    CrowdSecBehavior::Spam,
    CrowdSecBehavior::Test,
    CrowdSecBehavior::Unknown,
];

fn read(scenario: &str) -> CrowdSecScenarioReading {
    read_crowdsec_scenario(scenario)
}

#[test]
fn the_table_holds_crowdsecs_official_scenarios_from_a_named_hub_commit() {
    assert_eq!(CROWDSEC_HUB_INDEX_COMMIT.len(), 40);
    assert!(CROWDSEC_HUB_INDEX_COMMIT
        .chars()
        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
    assert!(CROWDSEC_HUB_SCENARIOS.len() > 150);
    for (name, _, _, _) in CROWDSEC_HUB_SCENARIOS {
        assert!(name.starts_with("crowdsecurity/"), "{name}");
    }
}

#[test]
fn every_technique_the_table_names_is_one_of_the_attack_matrixs() {
    for (name, _, techniques, _) in CROWDSEC_HUB_SCENARIOS {
        for technique in *techniques {
            assert!(
                resolve_mitre_technique_id(technique).is_some(),
                "{name}: {technique}"
            );
            assert_eq!(*technique, technique.to_uppercase());
        }
    }
}

#[test]
fn the_hubs_labels_win_over_what_a_name_would_say() {
    // Named like a brute force; the Hub says it catches scanners in a tarpit.
    assert_eq!(
        read("crowdsecurity/endlessh-bf").behavior,
        CrowdSecBehavior::Scan
    );
    // Named like a probe; the Hub says each is an exploit attempt.
    assert_eq!(
        read("crowdsecurity/http-sqli-probing").behavior,
        CrowdSecBehavior::Exploit
    );
    assert_eq!(
        read("crowdsecurity/http-xss-probing").severity,
        OcsfSeverity::High
    );
    // Named after CVEs; the Hub says it only probes for them.
    assert_eq!(
        read("crowdsecurity/http-cve-probing").behavior,
        CrowdSecBehavior::Scan
    );
}

#[test]
fn the_scenarios_nearly_every_installation_runs() {
    assert_eq!(
        read("crowdsecurity/ssh-bf"),
        CrowdSecScenarioReading {
            scenario: "crowdsecurity/ssh-bf".into(),
            behavior: CrowdSecBehavior::BruteForce,
            severity: OcsfSeverity::Medium,
            techniques: vec!["T1110".into()],
            tactics: vec!["TA0006".into()],
            label: "SSH Bruteforce".into(),
            is_from_hub: true,
        }
    );

    let probing = read("crowdsecurity/http-probing");
    assert_eq!(probing.severity, OcsfSeverity::Low);
    assert_eq!(probing.techniques, ["T1595"]);
    assert_eq!(probing.tactics, ["TA0043"]);

    assert_eq!(
        read("crowdsecurity/http-sensitive-files").techniques,
        ["T1595.003"]
    );
    assert_eq!(
        read("crowdsecurity/crowdsec-appsec-inband").severity,
        OcsfSeverity::High
    );
    assert_eq!(
        read("crowdsecurity/appsec-vpatch").label,
        "Blocked by CrowdSec AppSec"
    );
    assert_eq!(
        read("crowdsecurity/auditd-sus-exec").behavior,
        CrowdSecBehavior::PostExploitation
    );
    assert_eq!(
        read("crowdsecurity/impossible-travel").severity,
        OcsfSeverity::Medium
    );
    assert_eq!(
        read("crowdsecurity/http-dos-random-uri").behavior,
        CrowdSecBehavior::DenialOfService
    );
    assert_eq!(
        read("crowdsecurity/aws-cis-benchmark-security-group-change").severity,
        OcsfSeverity::Low
    );
    assert_eq!(
        read("crowdsecurity/http-generic-test").severity,
        OcsfSeverity::Informational
    );
}

#[test]
fn a_scenario_is_looked_up_exactly_as_it_is_named() {
    assert!(read(" crowdsecurity/ssh-bf ").is_from_hub);
    assert!(!read("CROWDSECURITY/SSH-BF").is_from_hub);
}

#[test]
fn a_scenario_read_by_its_name() {
    assert!(name_rules_compile());
    let cases = [
        (
            "LePresidente/http-generic-401-bf",
            CrowdSecBehavior::BruteForce,
        ),
        ("acme/gitea_bf", CrowdSecBehavior::BruteForce),
        ("acme/nextcloud-bruteforce", CrowdSecBehavior::BruteForce),
        ("acme/keycloak-user-enum", CrowdSecBehavior::BruteForce),
        ("acme/http-cve-2099-12345", CrowdSecBehavior::Exploit),
        ("acme/vpatch-cve-2024-1", CrowdSecBehavior::Exploit),
        ("acme/http-xxe", CrowdSecBehavior::Exploit),
        ("acme/owasp-crs-anomaly", CrowdSecBehavior::Exploit),
        (
            "acme/postexploit-reverse-shell",
            CrowdSecBehavior::PostExploitation,
        ),
        (
            "acme/post-exploitation-download",
            CrowdSecBehavior::PostExploitation,
        ),
        ("acme/http-dos", CrowdSecBehavior::DenialOfService),
        ("acme/nginx-rate-limit", CrowdSecBehavior::DenialOfService),
        ("acme/wordpress-crawl", CrowdSecBehavior::Crawl),
        ("acme/http-probing", CrowdSecBehavior::Scan),
        ("acme/port-scan", CrowdSecBehavior::Scan),
        ("acme/http-backdoor-attempts", CrowdSecBehavior::Scan),
        (
            "cbrandlehner/mailscanner-highscore-spam",
            CrowdSecBehavior::Spam,
        ),
        (
            "openappsec/openappsec-bot-protection",
            CrowdSecBehavior::Bot,
        ),
        ("acme/test", CrowdSecBehavior::Test),
        ("acme/generic-test-scenario", CrowdSecBehavior::Test),
        ("acme/contested-thing", CrowdSecBehavior::Unknown),
        ("acme/odd-thing", CrowdSecBehavior::Unknown),
        ("", CrowdSecBehavior::Unknown),
    ];
    for (name, behavior) in cases {
        assert_eq!(read_crowdsec_behavior_from_name(name), behavior, "{name}");
    }
}

#[test]
fn a_post_exploitation_name_is_never_read_as_an_exploit() {
    assert_eq!(
        read_crowdsec_behavior_from_name("acme/postexploit-cve-2024-1"),
        CrowdSecBehavior::PostExploitation
    );
}

#[test]
fn a_name_gets_its_familys_technique_and_tactic_and_no_label() {
    assert_eq!(
        read("acme/gitea_bf"),
        CrowdSecScenarioReading {
            scenario: "acme/gitea_bf".into(),
            behavior: CrowdSecBehavior::BruteForce,
            severity: OcsfSeverity::Medium,
            techniques: vec!["T1110".into()],
            tactics: vec!["TA0006".into()],
            label: String::new(),
            is_from_hub: false,
        }
    );
    assert!(read("acme/odd-thing").techniques.is_empty());
    assert!(read("acme/odd-thing").tactics.is_empty());
}

#[test]
fn every_familys_technique_is_one_of_the_matrixs() {
    for technique in BEHAVIORS.iter().filter_map(|behavior| behavior.technique()) {
        assert!(
            resolve_mitre_technique_id(technique).is_some(),
            "{technique}"
        );
    }
}

#[test]
fn exploits_are_high_brute_force_medium_scans_low_tests_informational() {
    assert_eq!(CrowdSecBehavior::Exploit.severity(), OcsfSeverity::High);
    assert_eq!(
        CrowdSecBehavior::PostExploitation.severity(),
        OcsfSeverity::High
    );
    assert_eq!(
        CrowdSecBehavior::BruteForce.severity(),
        OcsfSeverity::Medium
    );
    assert_eq!(CrowdSecBehavior::Unknown.severity(), OcsfSeverity::Medium);
    assert_eq!(CrowdSecBehavior::Scan.severity(), OcsfSeverity::Low);
    assert_eq!(
        CrowdSecBehavior::Test.severity(),
        OcsfSeverity::Informational
    );
    // Nothing CrowdSec detects is Critical: an attempt, not a breach.
    for behavior in BEHAVIORS {
        assert_ne!(behavior.severity(), OcsfSeverity::Critical, "{behavior:?}");
    }
}

#[test]
fn each_tactic_once_in_the_order_the_techniques_name_them() {
    assert_eq!(
        get_crowdsec_tactics(&["T1110", "T1110.001", "T1595"]),
        ["TA0006", "TA0043"]
    );
    assert!(get_crowdsec_tactics(&["T9999"]).is_empty());
}

#[test]
fn a_hub_scenarios_tactics_are_its_techniques() {
    let techniques = CROWDSEC_HUB_SCENARIOS
        .iter()
        .find(|(name, _, _, _)| *name == "crowdsecurity/asterisk_user_enum")
        .map(|(_, _, techniques, _)| *techniques)
        .unwrap_or_default();
    assert!(!techniques.is_empty());
    assert_eq!(
        read("crowdsecurity/asterisk_user_enum").tactics,
        get_crowdsec_tactics(techniques)
    );
}
