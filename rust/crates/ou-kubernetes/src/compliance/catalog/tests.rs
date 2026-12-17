//! Node's `KubernetesComplianceCatalog.test.ts` (#9627): every control of the Pod
//! Security Standards and every scored policy control of the CIS Kubernetes Benchmark has
//! a title, what it finds wrong and how to fix it; the rest of the benchmark is said not
//! to be scored, and why; and the benchmark's own text is never reproduced. With the
//! catalog's half of `KubernetesNodeBenchmarkCatalog.test.ts`'s two lookups.

use super::*;
use std::collections::BTreeMap;

/// The CIS Kubernetes Benchmark v2.0's section 5, by number, in its order.
const CIS_SECTION_FIVE: [&str; 34] = [
    "5.1.1", "5.1.2", "5.1.3", "5.1.4", "5.1.5", "5.1.6", "5.1.7", "5.1.8", "5.1.9", "5.1.10",
    "5.1.11", "5.1.12", "5.1.13", "5.2.1", "5.2.2", "5.2.3", "5.2.4", "5.2.5", "5.2.6", "5.2.7",
    "5.2.8", "5.2.9", "5.2.10", "5.2.11", "5.2.12", "5.3.1", "5.3.2", "5.4.1", "5.4.2", "5.5.1",
    "5.6.1", "5.6.2", "5.6.3", "5.6.4",
];

/// Node's `ALL_COMPLIANCE_FRAMEWORKS` (`Types/DataSecurity/ComplianceFramework`): the
/// data frameworks' values, which no Kubernetes framework may share.
const DATA_FRAMEWORKS: [&str; 9] = [
    "GDPR",
    "CCPA",
    "HIPAA",
    "PCI DSS",
    "SOC 2",
    "ISO 27001",
    "NIST CSF",
    "LGPD",
    "DPDP",
];

fn requirements(framework: KubernetesComplianceFramework) -> Vec<String> {
    get_kubernetes_compliance_controls(framework)
        .into_iter()
        .map(|control| control.requirement)
        .collect()
}

/// `/^[A-Z].*\.$/`: a sentence.
fn is_sentence(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_uppercase())
        && text.ends_with('.')
        && !text.contains(['\n', '\r'])
}

#[test]
fn the_frameworks_are_the_two_pod_security_standards_policies_the_cis_benchmark_and_the_nsa_cisa_guide(
) {
    let names: Vec<&str> = ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS
        .iter()
        .map(|framework| framework.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "PSS Baseline",
            "PSS Restricted",
            "CIS Kubernetes",
            "NSA/CISA Hardening"
        ]
    );
    for framework in ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS {
        assert!(is_kubernetes_compliance_framework(framework.as_str()));
        assert!(!DATA_FRAMEWORKS.contains(&framework.as_str()));
        let info = kubernetes_compliance_framework_info(framework);
        assert!(!info.full_name.is_empty());
        assert!(info.scope.ends_with('.'), "{}", info.scope);
    }
    assert!(!is_kubernetes_compliance_framework("GDPR"));
    // Node's `isKubernetesComplianceFramework(undefined)`: the Rust reads text only.
    assert!(!is_kubernetes_compliance_framework(""));
}

#[test]
fn baseline_has_the_standards_twelve_restricted_those_and_its_six_by_the_standards_names() {
    let baseline: Vec<String> = BASELINE_CONTROLS
        .iter()
        .map(|control| control.as_str().to_string())
        .collect();
    let restricted: Vec<String> = BASELINE_CONTROLS
        .iter()
        .chain(RESTRICTED_ONLY_CONTROLS.iter())
        .map(|control| control.as_str().to_string())
        .collect();
    assert_eq!(
        requirements(KubernetesComplianceFramework::PssBaseline),
        baseline
    );
    assert_eq!(
        requirements(KubernetesComplianceFramework::PssRestricted),
        restricted
    );
}

#[test]
fn the_cis_benchmarks_section_5_is_all_here_each_control_scored_or_said_not_to_be() {
    let scored = requirements(KubernetesComplianceFramework::CisKubernetes);
    let not_scored: Vec<String> = CIS_NOT_SCORED
        .iter()
        .filter(|group| group.id.starts_with("5."))
        .map(|group| group.id.to_string())
        .collect();
    let keys: Vec<String> = CIS_SCORED_CONTROLS
        .iter()
        .map(|(id, _)| id.to_string())
        .collect();
    assert_eq!(scored, keys);
    assert_eq!(scored.len(), 27);
    let mut all: Vec<String> = scored.iter().chain(&not_scored).cloned().collect();
    // `CIS_SECTION_FIVE.indexOf(a) - CIS_SECTION_FIVE.indexOf(b)`: -1 for none.
    let index_of = |id: &str| {
        CIS_SECTION_FIVE
            .iter()
            .position(|each| *each == id)
            .map_or(-1, |at| at as i64)
    };
    all.sort_by_key(|id| index_of(id));
    assert_eq!(all, CIS_SECTION_FIVE);
    for id in &not_scored {
        assert!(!scored.contains(id), "{id}");
    }
}

#[test]
fn every_control_says_what_it_finds_wrong_and_how_to_fix_it_each_in_a_sentence() {
    for control in KUBERNETES_COMPLIANCE_CONTROLS.iter() {
        assert!(!control.title.is_empty(), "{}", control.requirement);
        assert!(
            is_sentence(&control.description),
            "{}: {}",
            control.requirement,
            control.description
        );
        assert!(
            is_sentence(&control.fix),
            "{}: {}",
            control.requirement,
            control.fix
        );
        assert_eq!(
            control.is_numbered,
            control.framework == KubernetesComplianceFramework::CisKubernetes,
            "{}",
            control.requirement
        );
        // The guide numbers nothing: each of its controls names its section instead (#9875).
        assert_eq!(
            control
                .section
                .as_deref()
                .is_some_and(|section| !section.is_empty()),
            control.framework == KubernetesComplianceFramework::NsaCisaHardening,
            "{}",
            control.requirement
        );
    }
}

#[test]
fn a_setting_may_name_only_a_scored_control_of_its_framework() {
    use KubernetesComplianceFramework::{
        CisKubernetes, NsaCisaHardening, PssBaseline, PssRestricted,
    };
    assert!(is_kubernetes_compliance_requirement(
        PssRestricted,
        "Volume Types"
    ));
    assert!(!is_kubernetes_compliance_requirement(
        PssBaseline,
        "Volume Types"
    ));
    assert!(is_kubernetes_compliance_requirement(CisKubernetes, "5.1.3"));
    // Not scored here, so nothing to turn off.
    assert!(!is_kubernetes_compliance_requirement(
        CisKubernetes,
        "5.1.7"
    ));
    // A node or control plane control kube-bench scores (#9873), the generic benchmark's
    // or a managed platform's, may be named before it runs.
    for requirement in [
        "1.2.1",
        "2.1",
        "4.2.1",
        "EKS 3.2.1",
        "GKE 3.1.1",
        "AKS 3.2.9",
    ] {
        assert!(
            is_kubernetes_compliance_requirement(CisKubernetes, requirement),
            "{requirement}"
        );
    }
    // But never one outside the sections kube-bench reads, or another framework's.
    for requirement in ["6.1", "EKS 4.1.1", "EKS3.2.1", "eks 3.2.1", "4"] {
        assert!(
            !is_kubernetes_compliance_requirement(CisKubernetes, requirement),
            "{requirement}"
        );
    }
    assert!(!is_kubernetes_compliance_requirement(
        PssRestricted,
        "4.2.1"
    ));
    // The NSA/CISA guide's controls by their English titles (#9875).
    assert!(is_kubernetes_compliance_requirement(
        NsaCisaHardening,
        "Default-deny network policies"
    ));
    assert!(!is_kubernetes_compliance_requirement(
        NsaCisaHardening,
        "5.1.1"
    ));
}

// --- the CIS benchmark's own text ---

#[test]
fn no_title_description_or_fix_opens_as_the_benchmarks_recommendations_do() {
    let words: Vec<String> =
        get_kubernetes_compliance_controls(KubernetesComplianceFramework::CisKubernetes)
            .into_iter()
            .flat_map(|control| [control.title, control.description, control.fix])
            .chain(
                CIS_NOT_SCORED.iter().flat_map(|group| {
                    [group.title.to_string(), group.why.unwrap_or("").to_string()]
                }),
            )
            .collect();
    let openings = [
        "Ensure",
        "Minimize",
        "Minimise",
        "Avoid",
        "Limit use",
        "Prefer",
        "Consider",
        "Configure",
        "Create administrative",
        "Apply Security Context",
    ];
    for text in &words {
        assert!(
            !openings.iter().any(|opening| text.starts_with(opening)),
            "{text}"
        );
        assert!(
            !text.contains("(Manual)") && !text.contains("(Automated)"),
            "{text}"
        );
    }
}

// --- what the benchmark asks that is not scored ---

#[test]
fn says_plainly_which_need_node_or_control_plane_access_and_which_a_persons_review() {
    let mut by_reason: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for group in &CIS_NOT_SCORED {
        by_reason
            .entry(group.reason.as_str())
            .or_default()
            .push(group.id);
    }
    let expected: BTreeMap<&str, Vec<&str>> = [
        (
            CisNotScoredReason::NodeAccess.as_str(),
            vec!["1.1", "4.1", "4.2", "4.3"],
        ),
        (
            CisNotScoredReason::ControlPlaneAccess.as_str(),
            vec!["1.2", "1.3", "1.4", "2", "3.1", "3.2", "5.5.1"],
        ),
        (
            CisNotScoredReason::Manual.as_str(),
            vec!["5.1.6", "5.1.7", "5.3.1", "5.4.2", "5.6.1", "5.6.3"],
        ),
    ]
    .into_iter()
    .collect();
    assert_eq!(by_reason, expected);
}

#[test]
fn counts_the_benchmarks_97_node_and_control_plane_controls_and_its_7_policy_controls_no_api_answers(
) {
    assert_eq!(get_cis_not_scored_control_count(), 97 + 7);
}

#[test]
fn each_control_a_person_must_review_says_why() {
    for group in CIS_NOT_SCORED
        .iter()
        .filter(|group| group.reason == CisNotScoredReason::Manual)
    {
        assert!(group.why.is_some_and(is_sentence), "{}", group.id);
    }
}

// --- KubernetesNodeBenchmarkCatalog.test.ts: the catalog's half of its lookups ---

#[test]
fn found_by_its_requirement_in_the_cis_framework_as_a_numbered_control_read_on_the_nodes(
) -> Result<(), String> {
    let generic =
        find_kubernetes_compliance_control(KubernetesComplianceFramework::CisKubernetes, "1.2.16");
    let eks = find_kubernetes_compliance_control(
        KubernetesComplianceFramework::CisKubernetes,
        "EKS 3.2.4",
    )
    .ok_or("no EKS 3.2.4")?;
    assert_eq!(
        generic,
        Some(KubernetesComplianceControlInfo {
            framework: KubernetesComplianceFramework::CisKubernetes,
            requirement: "1.2.16".to_string(),
            is_numbered: true,
            title: "API server: audit log".to_string(),
            description: "The API server's flags, as it runs on each control plane node."
                .to_string(),
            fix: "Set {{setting}} in the API server's manifest on each control plane node."
                .to_string(),
            fix_slots: Some(
                [("setting".to_string(), "--audit-log-path=<file>".to_string())]
                    .into_iter()
                    .collect()
            ),
            section: None,
            is_node_control: Some(true),
        })
    );
    assert_eq!(eks.title, "Kubelet: read-only port closed");
    assert_eq!(
        eks.fix_slots,
        Some(
            [("setting".to_string(), "readOnlyPort: 0".to_string())]
                .into_iter()
                .collect()
        )
    );
    assert_eq!(
        find_kubernetes_compliance_control(KubernetesComplianceFramework::PssBaseline, "1.2.16"),
        None
    );
    Ok(())
}

#[test]
fn the_apis_controls_keep_their_own_words_5_x_is_never_a_node_control() -> Result<(), String> {
    let control =
        find_kubernetes_compliance_control(KubernetesComplianceFramework::CisKubernetes, "5.1.10")
            .ok_or("no 5.1.10")?;
    assert_eq!(control.is_node_control, None);
    assert_eq!(control.title, "Least access to the nodes/proxy subresource");
    Ok(())
}
