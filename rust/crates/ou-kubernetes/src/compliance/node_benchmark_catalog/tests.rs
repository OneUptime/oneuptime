//! Node's `KubernetesNodeBenchmarkCatalog.test.ts`: the CIS benchmarks' node and control
//! plane controls, in OneUptime's words (#9873). Every check kube-bench v0.16.0 scores -
//! marks automated - for the benchmarks the chart runs has a short title of OneUptime's
//! own and a fix with what to set or run drawn as code; none is the benchmark's text,
//! which CIS licenses for non-commercial use. The fixtures are what it scored on a real
//! kind cluster.
//!
//! The last two cases read the compliance catalog (`findKubernetesComplianceControl`);
//! here they pin what this catalog gives it, and the catalog's own half is its port's.

use super::*;
use crate::compliance::kube_bench_fixtures::{
    get_automated_checks, CONTROL_PLANE_CIS_1_12, WORKER_AKS_1_8, WORKER_CIS_1_12,
    WORKER_EKS_1_8_0, WORKER_GKE_1_9_0,
};
use crate::js::utf16_len;
use crate::js_builtins::{sort_code_units, trim};
use serde_json::json;

/// `NODE_BENCHMARK_FIX_TEMPLATES`: every translated word of a fix, in `FIX`'s order, for
/// the guards that read the catalog.
const NODE_BENCHMARK_FIX_TEMPLATES: &[&str] = &[
    FIX.api_server_set,
    FIX.api_server_remove,
    FIX.api_server_add,
    FIX.api_server_leave_out,
    FIX.controller_manager_set,
    FIX.controller_manager_leave_out,
    FIX.scheduler_set,
    FIX.etcd_set,
    FIX.kubelet_set,
    FIX.kube_proxy_set,
    FIX.control_plane_file,
    FIX.node_file,
];

/// `Object.values(NodeBenchmarkFamily)`.
const FAMILIES: [NodeBenchmarkFamily; 4] = [
    NodeBenchmarkFamily::Cis,
    NodeBenchmarkFamily::Eks,
    NodeBenchmarkFamily::Gke,
    NodeBenchmarkFamily::Aks,
];

/// `FAMILY_FIXTURES`.
fn family_fixtures() -> [(NodeBenchmarkFamily, Vec<&'static str>); 4] {
    [
        (
            NodeBenchmarkFamily::Cis,
            vec![CONTROL_PLANE_CIS_1_12, WORKER_CIS_1_12],
        ),
        (NodeBenchmarkFamily::Eks, vec![WORKER_EKS_1_8_0]),
        (NodeBenchmarkFamily::Gke, vec![WORKER_GKE_1_9_0]),
        (NodeBenchmarkFamily::Aks, vec![WORKER_AKS_1_8]),
    ]
}

/// `placeholders`: the slots a sentence names (`/\{\{(\w+)\}\}/g`), sorted.
fn placeholders(template: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let length = after
            .bytes()
            .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            .count();
        if length > 0 && after[length..].starts_with("}}") {
            found.push(after[..length].to_string());
            rest = &after[length + 2..];
        } else {
            rest = &rest[start + 1..];
        }
    }
    sort_code_units(&mut found);
    found
}

/// `/^[A-Z{].*\.$/`: a capital or a slot, then anything on one line, then a full stop.
fn is_sentence(text: &str) -> bool {
    let mut chars = text.chars();
    let first = chars.next();
    first.is_some_and(|c| c.is_ascii_uppercase() || c == '{')
        && chars
            .as_str()
            .strip_suffix('.')
            .is_some_and(|middle| !middle.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
}

fn slots(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(slot, value)| ((*slot).to_string(), (*value).to_string()))
        .collect()
}

// --- every check kube-bench scores on a real node is named ---

#[test]
fn each_familys_catalog_names_exactly_the_checks_kube_bench_v0_16_0_scored() {
    for (family, messages) in family_fixtures() {
        // Array.from(new Set(messages.flatMap(getAutomatedChecks))), sorted.
        let mut scored: Vec<String> = Vec::new();
        for id in messages
            .iter()
            .flat_map(|message| get_automated_checks(message))
        {
            if !scored.contains(&id) {
                scored.push(id);
            }
        }
        sort_code_units(&mut scored);
        let mut named = get_named_node_benchmark_checks(family);
        sort_code_units(&mut named);
        assert_eq!((family, scored), (family, named));
    }
}

#[test]
fn the_generic_benchmarks_control_plane_node_scored_all_65_of_its_automated_controls() {
    assert_eq!(get_automated_checks(CONTROL_PLANE_CIS_1_12).len(), 65);
    assert_eq!(
        get_named_node_benchmark_checks(NodeBenchmarkFamily::Cis).len(),
        65
    );
}

#[test]
fn a_check_no_catalog_names_is_still_scored_by_its_number_as_kube_benchs() {
    let info = get_node_benchmark_control_info(NodeBenchmarkFamily::Cis, "4.2.99");

    assert_eq!(info.title, "Checked by kube-bench");
    assert_eq!(info.requirement, "4.2.99");
    assert_eq!(info.fix.template, "");
}

// --- each control's words ---

#[test]
fn a_short_title_of_oneuptimes_own_never_the_benchmarks_recommendation() {
    for family in FAMILIES {
        for check_id in get_named_node_benchmark_checks(family) {
            let info = get_node_benchmark_control_info(family, &check_id);

            assert!(!info.title.is_empty(), "{}", info.requirement);
            assert!(utf16_len(&info.title) <= 70, "{}", info.requirement);
            // /^Ensure|\((Automated|Manual)\)/
            assert!(
                !info.title.starts_with("Ensure")
                    && !info.title.contains("(Automated)")
                    && !info.title.contains("(Manual)"),
                "{}",
                info.requirement
            );
            assert!(!info.title.ends_with('.'), "{}", info.requirement);
        }
    }
}

#[test]
fn a_fix_is_one_of_the_catalogs_sentences_with_every_slot_it_names_filled_with_code() {
    for family in FAMILIES {
        for check_id in get_named_node_benchmark_checks(family) {
            let info = get_node_benchmark_control_info(family, &check_id);

            assert!(
                NODE_BENCHMARK_FIX_TEMPLATES.contains(&info.fix.template.as_str()),
                "{}",
                info.requirement
            );
            let mut named: Vec<String> = info.fix.slots.keys().cloned().collect();
            sort_code_units(&mut named);
            assert_eq!(
                (info.requirement.as_str(), placeholders(&info.fix.template)),
                (info.requirement.as_str(), named)
            );

            for value in info.fix.slots.values() {
                assert!(utf16_len(trim(value)) > 0, "{}", info.requirement);
            }
        }
    }
}

#[test]
fn every_fix_sentence_is_a_sentence() {
    for template in NODE_BENCHMARK_FIX_TEMPLATES {
        assert!(is_sentence(template), "{template}");
    }
}

#[test]
fn a_managed_platforms_check_says_what_the_generic_benchmarks_says_where_it_checks_the_same_thing()
{
    let pairs = [
        (NodeBenchmarkFamily::Eks, "3.2.1", "4.2.1"),
        (NodeBenchmarkFamily::Eks, "3.2.2", "4.2.2"),
        (NodeBenchmarkFamily::Aks, "3.2.3", "4.2.3"),
        (NodeBenchmarkFamily::Aks, "3.2.6", "4.2.6"),
        (NodeBenchmarkFamily::Eks, "3.2.8", "4.2.10"),
        (NodeBenchmarkFamily::Gke, "3.1.2", "4.1.6"),
    ];

    for (family, managed, generic) in pairs {
        assert_eq!(
            get_node_benchmark_control_info(family, managed).title,
            get_node_benchmark_control_info(NodeBenchmarkFamily::Cis, generic).title,
            "{managed} {generic}"
        );
    }
}

#[test]
fn and_keeps_its_own_paths_a_platforms_nodes_keep_the_kubelets_files_elsewhere() {
    assert_eq!(
        get_node_benchmark_control_info(NodeBenchmarkFamily::Eks, "3.1.3")
            .fix
            .slots,
        slots(&[("setting", "chmod 644 /etc/kubernetes/kubelet/config.json")])
    );
    assert_eq!(
        get_node_benchmark_control_info(NodeBenchmarkFamily::Gke, "3.1.3")
            .fix
            .slots,
        slots(&[("setting", "chmod 644 /home/kubernetes/kubelet-config.yaml")])
    );
    assert_eq!(
        get_node_benchmark_control_info(NodeBenchmarkFamily::Aks, "3.1.3")
            .fix
            .slots,
        slots(&[("setting", "chmod 644 /etc/default/kubeletconfig.json")])
    );
    assert_eq!(
        get_node_benchmark_control_info(NodeBenchmarkFamily::Cis, "4.1.9")
            .fix
            .slots,
        slots(&[("setting", "chmod 600 /var/lib/kubelet/config.yaml")])
    );
}

#[test]
fn a_flag_the_api_server_must_have_add_or_leave_out_as_code() -> Result<(), String> {
    let fix = |check_id: &str| {
        serde_json::to_value(
            get_node_benchmark_control_info(NodeBenchmarkFamily::Cis, check_id).fix,
        )
        .map_err(|error| error.to_string())
    };

    assert_eq!(
        fix("1.2.15")?,
        json!({
            "template": "Set {{setting}} in the API server's manifest on each control plane node.",
            "slots": { "setting": "--profiling=false" },
        })
    );
    assert_eq!(
        fix("1.2.14")?,
        json!({
            "template": "Add {{value}} to the API server's {{flag}} on each control plane node.",
            "slots": { "value": "NodeRestriction", "flag": "--enable-admission-plugins" },
        })
    );
    assert_eq!(
        fix("1.2.6")?,
        json!({
            "template": "Leave {{value}} out of the API server's {{flag}} on each control plane node.",
            "slots": { "value": "AlwaysAllow", "flag": "--authorization-mode" },
        })
    );
    Ok(())
}

// --- sections ---

#[test]
fn each_check_is_in_its_benchmarks_section_and_the_control_planes_are_said_to_be() {
    let section_id = |family: NodeBenchmarkFamily, check_id: &str| {
        get_node_benchmark_section(family, check_id).map(|section| section.id)
    };

    assert_eq!(section_id(NodeBenchmarkFamily::Cis, "1.2.15"), Some("1.2"));
    assert_eq!(section_id(NodeBenchmarkFamily::Cis, "2.1"), Some("2"));
    assert_eq!(section_id(NodeBenchmarkFamily::Cis, "4.2.1"), Some("4.2"));
    assert_eq!(section_id(NodeBenchmarkFamily::Eks, "3.2.1"), Some("3.2"));
    assert!(get_node_benchmark_control_info(NodeBenchmarkFamily::Cis, "1.1.12").is_control_plane);
    assert!(!get_node_benchmark_control_info(NodeBenchmarkFamily::Cis, "4.1.1").is_control_plane);
    assert!(!get_node_benchmark_control_info(NodeBenchmarkFamily::Eks, "3.1.1").is_control_plane);
}

#[test]
fn each_section_says_what_its_controls_look_at_and_a_control_says_its_sections() {
    for family in FAMILIES {
        for section in get_node_benchmark_sections(family) {
            assert!(section.description.ends_with('.'), "{}", section.id);
        }

        for check_id in get_named_node_benchmark_checks(family) {
            assert_eq!(
                Some(get_node_benchmark_control_info(family, &check_id).description),
                get_node_benchmark_section(family, &check_id)
                    .map(|section| section.description.to_string()),
                "{check_id}"
            );
        }
    }
}

// --- a node control as every other control reads ---

/// The node catalog's half: the words `findKubernetesComplianceControl` gives a CIS
/// requirement kube-bench numbers (its answer, `isNumbered` and `isNodeControl`, and
/// the PSS framework finding none, are the compliance catalog's port's).
#[test]
fn found_by_its_requirement_in_the_cis_framework_as_a_numbered_control_read_on_the_nodes(
) -> Result<(), String> {
    let generic = find_node_benchmark_control_info("1.2.16").ok_or("no 1.2.16")?;
    let eks = find_node_benchmark_control_info("EKS 3.2.4").ok_or("no EKS 3.2.4")?;

    assert_eq!(
        serde_json::to_value(&generic).map_err(|error| error.to_string())?,
        json!({
            "family": "cis",
            "checkId": "1.2.16",
            "requirement": "1.2.16",
            "title": "API server: audit log",
            "description": "The API server's flags, as it runs on each control plane node.",
            "fix": {
                "template": "Set {{setting}} in the API server's manifest on each control plane node.",
                "slots": { "setting": "--audit-log-path=<file>" },
            },
            "isControlPlane": true,
        })
    );
    assert_eq!(eks.title, "Kubelet: read-only port closed");
    assert_eq!(eks.fix.slots, slots(&[("setting", "readOnlyPort: 0")]));
    assert_eq!(find_node_benchmark_control_info("5.1.1"), None);
    Ok(())
}

/// The node catalog's half: 5.10 is no requirement of a node control (the API control's
/// own words are the compliance catalog's port's).
#[test]
fn the_apis_controls_keep_their_own_words_5_x_is_never_a_node_control() {
    assert_eq!(find_node_benchmark_control_info("5.1.10"), None);
}

#[test]
fn catalog_const_builders_produce_valid_check_words() {
    let f1 = set(FIX.kube_proxy_set, "metricsBindAddress: 127.0.0.1:10249");
    assert_eq!(f1.words().template, FIX.kube_proxy_set);
    let f2 = value_of(FIX.api_server_add, "false", "--profiling");
    assert_eq!(f2.words().template, FIX.api_server_add);
    let cp = control_plane_file("Title", PERMISSIONS_600, "/etc/kubernetes/admin.conf");
    assert_eq!(cp.words().title, "Title");
    let nf = node_file("NodeTitle", OWNED_BY_ROOT, "/var/lib/kubelet/config.yaml");
    assert_eq!(nf.words().title, "NodeTitle");
    let managed = managed_node_checks("/etc/k/kubeconfig", "/etc/k/config.yaml");
    assert_eq!(managed.len(), 13);
}
