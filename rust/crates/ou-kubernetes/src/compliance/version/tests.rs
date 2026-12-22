//! Node's `KubernetesVersion.test.ts`: the cluster's Kubernetes version, as the
//! compliance scoring reads it from its nodes' kubelets (#9627): the Pod Security
//! Standards it is scored against are the ones of its version.

use super::*;

fn v(major: f64, minor: f64) -> KubernetesVersion {
    KubernetesVersion { major, minor }
}

#[test]
fn reads_the_kubelet_versions_managed_and_self_run_clusters_report() {
    for (text, minor) in [
        ("v1.31.4-eks-1a2b3c4", 31.0),
        ("v1.30.2+k3s1", 30.0),
        ("v1.32.1-gke.1357001", 32.0),
        ("1.29", 29.0),
        (" v1.33.0 ", 33.0),
    ] {
        assert_eq!(
            parse_kubernetes_version(Some(text)),
            Some(v(1.0, minor)),
            "{text}"
        );
    }
}

#[test]
fn is_none_for_what_is_not_a_version() {
    for text in [
        Some(""),
        None,
        Some("latest"),
        Some("v1"),
        Some("x1.2.3"),
        Some("1.x"),
    ] {
        assert_eq!(parse_kubernetes_version(text), None, "{text:?}");
    }
}

#[test]
fn orders_by_major_then_minor() {
    let v128 = v(1.0, 28.0);
    let v131 = v(1.0, 31.0);
    assert!(compare_kubernetes_versions(&v128, &v131) < 0.0);
    assert!(compare_kubernetes_versions(&v131, &v128) > 0.0);
    assert_eq!(compare_kubernetes_versions(&v131, &v(1.0, 31.0)), 0.0);
    assert!(is_at_least_minor(&v131, 31.0));
    assert!(!is_at_least_minor(&v131, 32.0));
    assert!(is_at_least_minor(&v(2.0, 0.0), 99.0));
    assert_eq!(format_kubernetes_version(&v131), "1.31");
}

#[test]
fn the_newest_of_a_clusters_kubelets_is_its_version() {
    assert_eq!(
        get_newest_kubernetes_version([
            Some("v1.30.9-eks-a"),
            Some("v1.31.4-eks-b"),
            Some(""),
            None,
            Some("v1.31.1-eks-c"),
        ]),
        Some(v(1.0, 31.0))
    );
    assert_eq!(get_newest_kubernetes_version([]), None);
    assert_eq!(get_newest_kubernetes_version([Some("unknown")]), None);
}

#[test]
fn scores_a_cluster_against_its_own_versions_standard() {
    assert_eq!(
        get_pod_security_standard_version(Some(v(1.0, 31.0))),
        v(1.0, 31.0)
    );
}

#[test]
fn scores_a_newer_cluster_or_one_whose_version_is_not_known_against_the_newest_standard_known() {
    assert_eq!(
        get_pod_security_standard_version(Some(v(1.0, 40.0))),
        NEWEST_POD_SECURITY_STANDARD
    );
    assert_eq!(
        get_pod_security_standard_version(None),
        NEWEST_POD_SECURITY_STANDARD
    );
    assert_eq!(NEWEST_POD_SECURITY_STANDARD, v(1.0, 37.0));
}

#[test]
fn reads_digits_as_parse_int_does_and_nothing_after_the_minor_but_a_separator() {
    assert_eq!(
        parse_kubernetes_version(Some("v01.031")),
        Some(v(1.0, 31.0))
    );
    assert_eq!(parse_kubernetes_version(Some("1.31x")), None);
    assert_eq!(parse_kubernetes_version(Some("V1.31")), None);
    assert_eq!(format_kubernetes_version(&v(1.0, 1e21)), "1.1e+21");
}
