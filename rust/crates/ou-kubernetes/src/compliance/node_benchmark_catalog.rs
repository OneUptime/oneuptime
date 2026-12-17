//! The CIS benchmarks' node and control plane controls, as kube-bench reads them (#9873,
//! Node's `KubernetesNodeBenchmarkCatalog`).
//!
//! Each control a supported benchmark scores - kube-bench marks it automated - with a
//! short title of OneUptime's own and how to fix it in a line, never the benchmark's
//! text, which CIS licenses for non-commercial use; each keeps the benchmark's number.
//! The checks are named by what they check, so the managed platforms' benchmarks (CIS
//! Amazon EKS, GKE and AKS Benchmarks) share the generic benchmark's words where they
//! check the same thing, and keep a fix of their own where their files live elsewhere.
//!
//! A fix is a sentence with what to set or run in it, drawn as code in every language:
//! "Set {{setting}} in the API server's manifest on each control plane node." with
//! `--profiling=false`. Paths are kubeadm's on the generic benchmark, each platform's
//! own on its benchmark's. The words are keys of the Dashboard's locales, verbatim.

use crate::node_benchmark::{
    get_node_benchmark_requirement, read_node_benchmark_requirement, sort_check_ids,
    NodeBenchmarkFamily,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// How each is fixed: a sentence with what to set in it
// ---------------------------------------------------------------------------

/// `FIX`'s sentences, by Node's keys.
struct FixSentences {
    api_server_set: &'static str,
    api_server_remove: &'static str,
    api_server_add: &'static str,
    api_server_leave_out: &'static str,
    controller_manager_set: &'static str,
    controller_manager_leave_out: &'static str,
    scheduler_set: &'static str,
    etcd_set: &'static str,
    kubelet_set: &'static str,
    kube_proxy_set: &'static str,
    control_plane_file: &'static str,
    node_file: &'static str,
}

/// `FIX`: each takes `{{setting}}`, or `{{value}}` and `{{flag}}`, drawn as code.
const FIX: FixSentences = FixSentences {
    api_server_set: "Set {{setting}} in the API server's manifest on each control plane node.",
    api_server_remove:
        "Remove {{setting}} from the API server's manifest on each control plane node.",
    api_server_add: "Add {{value}} to the API server's {{flag}} on each control plane node.",
    api_server_leave_out:
        "Leave {{value}} out of the API server's {{flag}} on each control plane node.",
    controller_manager_set:
        "Set {{setting}} in the controller manager's manifest on each control plane node.",
    controller_manager_leave_out:
        "Leave {{value}} out of the controller manager's {{flag}} on each control plane node.",
    scheduler_set: "Set {{setting}} in the scheduler's manifest on each control plane node.",
    etcd_set: "Set {{setting}} in etcd's manifest on each node that runs it.",
    kubelet_set: "Set {{setting}} in the kubelet's configuration file on each node, then restart the kubelet.",
    kube_proxy_set: "Set {{setting}} in kube-proxy's configuration, then restart its pods.",
    control_plane_file: "Run {{setting}} on each control plane node.",
    node_file: "Run {{setting}} on each node.",
};

/// `NODE_BENCHMARK_FIX_TEMPLATES`: every translated word of a fix, in `FIX`'s order, for
/// the guards that read the catalog.
pub const NODE_BENCHMARK_FIX_TEMPLATES: &[&str] = &[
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

/// `NodeBenchmarkFix`: how a control is fixed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeBenchmarkFix {
    /// `template`: a sentence of `FIX`'s, in the reader's language ("" for a check the
    /// catalog does not name).
    pub template: String,
    /// `slots`: what it says to set or run, as written, by the slot it fills - drawn as
    /// code.
    pub slots: BTreeMap<String, String>,
}

/// `NodeBenchmarkCheckWords`: what a check is called, and how it is fixed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeBenchmarkCheckWords {
    /// `title`.
    pub title: String,
    /// `fix`.
    pub fix: NodeBenchmarkFix,
}

/// A fix as the catalog keeps it: a sentence of `FIX`'s, and what fills its slots.
#[derive(Debug, Clone, Copy)]
enum Fix {
    /// `set(template, setting)`.
    Set(&'static str, &'static str),
    /// `set(template, `${command} ${path}`)`: a file to run a command on.
    File(&'static str, &'static str, &'static str),
    /// `valueOf(template, value, flag)`.
    ValueOf(&'static str, &'static str, &'static str),
}

impl Fix {
    fn words(self) -> NodeBenchmarkFix {
        let (template, slots) = match self {
            Self::Set(template, setting) => (template, vec![("setting", setting.to_string())]),
            Self::File(template, command, path) => {
                (template, vec![("setting", format!("{command} {path}"))])
            }
            Self::ValueOf(template, value, flag) => (
                template,
                vec![("value", value.to_string()), ("flag", flag.to_string())],
            ),
        };
        NodeBenchmarkFix {
            template: template.to_string(),
            slots: slots
                .into_iter()
                .map(|(slot, value)| (slot.to_string(), value))
                .collect(),
        }
    }
}

/// A check's words as the catalog keeps them.
#[derive(Debug, Clone, Copy)]
struct CheckWords {
    title: &'static str,
    fix: Fix,
}

impl CheckWords {
    fn words(self) -> NodeBenchmarkCheckWords {
        NodeBenchmarkCheckWords {
            title: self.title.to_string(),
            fix: self.fix.words(),
        }
    }
}

/// `set`.
const fn set(template: &'static str, setting: &'static str) -> Fix {
    Fix::Set(template, setting)
}

/// `valueOf`.
const fn value_of(template: &'static str, value: &'static str, flag: &'static str) -> Fix {
    Fix::ValueOf(template, value, flag)
}

// ---------------------------------------------------------------------------
// The checks, by what they check
// ---------------------------------------------------------------------------

/// `PERMISSIONS_600`.
const PERMISSIONS_600: &str = "chmod 600";
/// `OWNED_BY_ROOT`.
const OWNED_BY_ROOT: &str = "chown root:root";

/// `controlPlaneFile`.
const fn control_plane_file(
    title: &'static str,
    command: &'static str,
    path: &'static str,
) -> CheckWords {
    CheckWords {
        title,
        fix: Fix::File(FIX.control_plane_file, command, path),
    }
}

/// `nodeFile`.
const fn node_file(title: &'static str, command: &'static str, path: &'static str) -> CheckWords {
    CheckWords {
        title,
        fix: Fix::File(FIX.node_file, command, path),
    }
}

/// `KUBELET_KUBECONFIG_600`.
const KUBELET_KUBECONFIG_600: &str = "Kubelet kubeconfig: permissions 600 or stricter";
/// `KUBELET_KUBECONFIG_644`.
const KUBELET_KUBECONFIG_644: &str = "Kubelet kubeconfig: permissions 644 or stricter";
/// `KUBELET_KUBECONFIG_OWNER`.
const KUBELET_KUBECONFIG_OWNER: &str = "Kubelet kubeconfig owned by root:root";
/// `KUBELET_CONFIG_600`.
const KUBELET_CONFIG_600: &str = "Kubelet configuration file: permissions 600 or stricter";
/// `KUBELET_CONFIG_644`.
const KUBELET_CONFIG_644: &str = "Kubelet configuration file: permissions 644 or stricter";
/// `KUBELET_CONFIG_OWNER`.
const KUBELET_CONFIG_OWNER: &str = "Kubelet configuration file owned by root:root";

/// `KUBELET_CHECKS`, by Node's keys.
struct KubeletChecks {
    anonymous_auth: CheckWords,
    authorization_mode: CheckWords,
    client_ca: CheckWords,
    read_only_port: CheckWords,
    streaming_idle_timeout: CheckWords,
    iptables_util_chains: CheckWords,
    event_record_qps: CheckWords,
    rotate_certificates: CheckWords,
    rotate_server_certificates: CheckWords,
}

/// `KUBELET_CHECKS`: the kubelet's configuration, as every benchmark checks it.
const KUBELET_CHECKS: KubeletChecks = KubeletChecks {
    anonymous_auth: CheckWords {
        title: "Kubelet: anonymous requests refused",
        fix: set(FIX.kubelet_set, "authentication.anonymous.enabled: false"),
    },
    authorization_mode: CheckWords {
        title: "Kubelet: no AlwaysAllow authorization",
        fix: set(FIX.kubelet_set, "authorization.mode: Webhook"),
    },
    client_ca: CheckWords {
        title: "Kubelet: client CA",
        fix: set(
            FIX.kubelet_set,
            "authentication.x509.clientCAFile: <CA file>",
        ),
    },
    read_only_port: CheckWords {
        title: "Kubelet: read-only port closed",
        fix: set(FIX.kubelet_set, "readOnlyPort: 0"),
    },
    streaming_idle_timeout: CheckWords {
        title: "Kubelet: idle streaming connections time out",
        fix: set(FIX.kubelet_set, "streamingConnectionIdleTimeout: 4h0m0s"),
    },
    iptables_util_chains: CheckWords {
        title: "Kubelet manages its iptables chains",
        fix: set(FIX.kubelet_set, "makeIPTablesUtilChains: true"),
    },
    event_record_qps: CheckWords {
        title: "Kubelet: every event recorded",
        fix: set(FIX.kubelet_set, "eventRecordQPS: 0"),
    },
    rotate_certificates: CheckWords {
        title: "Kubelet: client certificates rotated",
        fix: set(FIX.kubelet_set, "rotateCertificates: true"),
    },
    rotate_server_certificates: CheckWords {
        title: "Kubelet: serving certificates rotated",
        fix: set(
            FIX.kubelet_set,
            "featureGates.RotateKubeletServerCertificate: true",
        ),
    },
};

/// `CIS_CHECKS`: the generic CIS Kubernetes Benchmark's (cis-1.12, cis-1.11), sections 1
/// to 4, as kube-bench numbers them, and as OneUptime's CIS Kubernetes Benchmark v2.0
/// does. In Node's order.
static CIS_CHECKS: [(&str, CheckWords); 65] = [
    (
        "1.1.1",
        control_plane_file(
            "API server manifest: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/kubernetes/manifests/kube-apiserver.yaml",
        ),
    ),
    (
        "1.1.2",
        control_plane_file(
            "API server manifest owned by root:root",
            OWNED_BY_ROOT,
            "/etc/kubernetes/manifests/kube-apiserver.yaml",
        ),
    ),
    (
        "1.1.3",
        control_plane_file(
            "Controller manager manifest: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/kubernetes/manifests/kube-controller-manager.yaml",
        ),
    ),
    (
        "1.1.4",
        control_plane_file(
            "Controller manager manifest owned by root:root",
            OWNED_BY_ROOT,
            "/etc/kubernetes/manifests/kube-controller-manager.yaml",
        ),
    ),
    (
        "1.1.5",
        control_plane_file(
            "Scheduler manifest: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/kubernetes/manifests/kube-scheduler.yaml",
        ),
    ),
    (
        "1.1.6",
        control_plane_file(
            "Scheduler manifest owned by root:root",
            OWNED_BY_ROOT,
            "/etc/kubernetes/manifests/kube-scheduler.yaml",
        ),
    ),
    (
        "1.1.7",
        control_plane_file(
            "etcd manifest: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/kubernetes/manifests/etcd.yaml",
        ),
    ),
    (
        "1.1.8",
        control_plane_file(
            "etcd manifest owned by root:root",
            OWNED_BY_ROOT,
            "/etc/kubernetes/manifests/etcd.yaml",
        ),
    ),
    (
        "1.1.11",
        control_plane_file(
            "etcd data directory: permissions 700 or stricter",
            "chmod 700",
            "/var/lib/etcd",
        ),
    ),
    (
        "1.1.12",
        control_plane_file(
            "etcd data directory owned by etcd:etcd",
            "chown etcd:etcd",
            "/var/lib/etcd",
        ),
    ),
    (
        "1.1.13",
        control_plane_file(
            "admin.conf and super-admin.conf: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/kubernetes/admin.conf /etc/kubernetes/super-admin.conf",
        ),
    ),
    (
        "1.1.14",
        control_plane_file(
            "admin.conf and super-admin.conf owned by root:root",
            OWNED_BY_ROOT,
            "/etc/kubernetes/admin.conf /etc/kubernetes/super-admin.conf",
        ),
    ),
    (
        "1.1.15",
        control_plane_file(
            "Scheduler kubeconfig: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/kubernetes/scheduler.conf",
        ),
    ),
    (
        "1.1.16",
        control_plane_file(
            "Scheduler kubeconfig owned by root:root",
            OWNED_BY_ROOT,
            "/etc/kubernetes/scheduler.conf",
        ),
    ),
    (
        "1.1.17",
        control_plane_file(
            "Controller manager kubeconfig: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/kubernetes/controller-manager.conf",
        ),
    ),
    (
        "1.1.18",
        control_plane_file(
            "Controller manager kubeconfig owned by root:root",
            OWNED_BY_ROOT,
            "/etc/kubernetes/controller-manager.conf",
        ),
    ),
    (
        "1.1.19",
        control_plane_file(
            "Kubernetes PKI directory and files owned by root:root",
            "chown -R root:root",
            "/etc/kubernetes/pki/",
        ),
    ),
    (
        "1.2.2",
        CheckWords {
            title: "API server: no static token file",
            fix: set(FIX.api_server_remove, "--token-auth-file"),
        },
    ),
    (
        "1.2.4",
        CheckWords {
            title: "API server: kubelet client certificate and key",
            fix: set(
                FIX.api_server_set,
                "--kubelet-client-certificate=<file> --kubelet-client-key=<file>",
            ),
        },
    ),
    (
        "1.2.5",
        CheckWords {
            title: "API server verifies kubelets' serving certificates",
            fix: set(
                FIX.api_server_set,
                "--kubelet-certificate-authority=<CA file>",
            ),
        },
    ),
    (
        "1.2.6",
        CheckWords {
            title: "API server: no AlwaysAllow authorization",
            fix: value_of(
                FIX.api_server_leave_out,
                "AlwaysAllow",
                "--authorization-mode",
            ),
        },
    ),
    (
        "1.2.7",
        CheckWords {
            title: "API server: Node authorization",
            fix: value_of(FIX.api_server_add, "Node", "--authorization-mode"),
        },
    ),
    (
        "1.2.8",
        CheckWords {
            title: "API server: RBAC authorization",
            fix: value_of(FIX.api_server_add, "RBAC", "--authorization-mode"),
        },
    ),
    (
        "1.2.10",
        CheckWords {
            title: "Admission plugin AlwaysAdmit off",
            fix: value_of(
                FIX.api_server_leave_out,
                "AlwaysAdmit",
                "--enable-admission-plugins",
            ),
        },
    ),
    (
        "1.2.12",
        CheckWords {
            title: "Admission plugin ServiceAccount on",
            fix: value_of(
                FIX.api_server_leave_out,
                "ServiceAccount",
                "--disable-admission-plugins",
            ),
        },
    ),
    (
        "1.2.13",
        CheckWords {
            title: "Admission plugin NamespaceLifecycle on",
            fix: value_of(
                FIX.api_server_leave_out,
                "NamespaceLifecycle",
                "--disable-admission-plugins",
            ),
        },
    ),
    (
        "1.2.14",
        CheckWords {
            title: "Admission plugin NodeRestriction on",
            fix: value_of(
                FIX.api_server_add,
                "NodeRestriction",
                "--enable-admission-plugins",
            ),
        },
    ),
    (
        "1.2.15",
        CheckWords {
            title: "API server: profiling off",
            fix: set(FIX.api_server_set, "--profiling=false"),
        },
    ),
    (
        "1.2.16",
        CheckWords {
            title: "API server: audit log",
            fix: set(FIX.api_server_set, "--audit-log-path=<file>"),
        },
    ),
    (
        "1.2.17",
        CheckWords {
            title: "API server: audit logs kept 30 days or more",
            fix: set(FIX.api_server_set, "--audit-log-maxage=30"),
        },
    ),
    (
        "1.2.18",
        CheckWords {
            title: "API server: 10 audit log files or more kept",
            fix: set(FIX.api_server_set, "--audit-log-maxbackup=10"),
        },
    ),
    (
        "1.2.19",
        CheckWords {
            title: "API server: audit log files rotated at 100 MB or more",
            fix: set(FIX.api_server_set, "--audit-log-maxsize=100"),
        },
    ),
    (
        "1.2.21",
        CheckWords {
            title: "API server checks service account tokens against etcd",
            fix: set(FIX.api_server_set, "--service-account-lookup=true"),
        },
    ),
    (
        "1.2.22",
        CheckWords {
            title: "API server: service account key file",
            fix: set(FIX.api_server_set, "--service-account-key-file=<file>"),
        },
    ),
    (
        "1.2.23",
        CheckWords {
            title: "API server: client certificate for etcd",
            fix: set(
                FIX.api_server_set,
                "--etcd-certfile=<file> --etcd-keyfile=<file>",
            ),
        },
    ),
    (
        "1.2.24",
        CheckWords {
            title: "API server: TLS certificate and key",
            fix: set(
                FIX.api_server_set,
                "--tls-cert-file=<file> --tls-private-key-file=<file>",
            ),
        },
    ),
    (
        "1.2.25",
        CheckWords {
            title: "API server: client CA",
            fix: set(FIX.api_server_set, "--client-ca-file=<CA file>"),
        },
    ),
    (
        "1.2.26",
        CheckWords {
            title: "API server verifies etcd's certificate",
            fix: set(FIX.api_server_set, "--etcd-cafile=<CA file>"),
        },
    ),
    (
        "1.2.30",
        CheckWords {
            title: "API server: service account tokens not extended",
            fix: set(
                FIX.api_server_set,
                "--service-account-extend-token-expiration=false",
            ),
        },
    ),
    (
        "1.3.2",
        CheckWords {
            title: "Controller manager: profiling off",
            fix: set(FIX.controller_manager_set, "--profiling=false"),
        },
    ),
    (
        "1.3.3",
        CheckWords {
            title: "Controller manager: a service account per controller",
            fix: set(
                FIX.controller_manager_set,
                "--use-service-account-credentials=true",
            ),
        },
    ),
    (
        "1.3.4",
        CheckWords {
            title: "Controller manager: service account private key",
            fix: set(
                FIX.controller_manager_set,
                "--service-account-private-key-file=<file>",
            ),
        },
    ),
    (
        "1.3.5",
        CheckWords {
            title: "Controller manager: root CA for service accounts",
            fix: set(FIX.controller_manager_set, "--root-ca-file=<CA file>"),
        },
    ),
    (
        "1.3.6",
        CheckWords {
            title: "Controller manager: kubelet serving certificates rotated",
            fix: value_of(
                FIX.controller_manager_leave_out,
                "RotateKubeletServerCertificate=false",
                "--feature-gates",
            ),
        },
    ),
    (
        "1.3.7",
        CheckWords {
            title: "Controller manager bound to localhost",
            fix: set(FIX.controller_manager_set, "--bind-address=127.0.0.1"),
        },
    ),
    (
        "1.4.1",
        CheckWords {
            title: "Scheduler: profiling off",
            fix: set(FIX.scheduler_set, "--profiling=false"),
        },
    ),
    (
        "1.4.2",
        CheckWords {
            title: "Scheduler bound to localhost",
            fix: set(FIX.scheduler_set, "--bind-address=127.0.0.1"),
        },
    ),
    (
        "2.1",
        CheckWords {
            title: "etcd: TLS certificate and key",
            fix: set(FIX.etcd_set, "--cert-file=<file> --key-file=<file>"),
        },
    ),
    (
        "2.2",
        CheckWords {
            title: "etcd: client certificates required",
            fix: set(FIX.etcd_set, "--client-cert-auth=true"),
        },
    ),
    (
        "2.3",
        CheckWords {
            title: "etcd: no self-signed TLS",
            fix: set(FIX.etcd_set, "--auto-tls=false"),
        },
    ),
    (
        "2.4",
        CheckWords {
            title: "etcd: peer TLS certificate and key",
            fix: set(
                FIX.etcd_set,
                "--peer-cert-file=<file> --peer-key-file=<file>",
            ),
        },
    ),
    (
        "2.5",
        CheckWords {
            title: "etcd: peer certificates required",
            fix: set(FIX.etcd_set, "--peer-client-cert-auth=true"),
        },
    ),
    (
        "2.6",
        CheckWords {
            title: "etcd: no self-signed peer TLS",
            fix: set(FIX.etcd_set, "--peer-auto-tls=false"),
        },
    ),
    (
        "4.1.1",
        node_file(
            "Kubelet service file: permissions 600 or stricter",
            PERMISSIONS_600,
            "/etc/systemd/system/kubelet.service.d/10-kubeadm.conf",
        ),
    ),
    (
        "4.1.2",
        node_file(
            "Kubelet service file owned by root:root",
            OWNED_BY_ROOT,
            "/etc/systemd/system/kubelet.service.d/10-kubeadm.conf",
        ),
    ),
    (
        "4.1.5",
        node_file(
            KUBELET_KUBECONFIG_600,
            PERMISSIONS_600,
            "/etc/kubernetes/kubelet.conf",
        ),
    ),
    (
        "4.1.6",
        node_file(
            KUBELET_KUBECONFIG_OWNER,
            OWNED_BY_ROOT,
            "/etc/kubernetes/kubelet.conf",
        ),
    ),
    (
        "4.1.9",
        node_file(
            KUBELET_CONFIG_600,
            PERMISSIONS_600,
            "/var/lib/kubelet/config.yaml",
        ),
    ),
    (
        "4.1.10",
        node_file(
            KUBELET_CONFIG_OWNER,
            OWNED_BY_ROOT,
            "/var/lib/kubelet/config.yaml",
        ),
    ),
    ("4.2.1", KUBELET_CHECKS.anonymous_auth),
    ("4.2.2", KUBELET_CHECKS.authorization_mode),
    ("4.2.3", KUBELET_CHECKS.client_ca),
    ("4.2.6", KUBELET_CHECKS.iptables_util_chains),
    ("4.2.10", KUBELET_CHECKS.rotate_certificates),
    (
        "4.3.1",
        CheckWords {
            title: "kube-proxy metrics bound to localhost",
            fix: set(FIX.kube_proxy_set, "metricsBindAddress: 127.0.0.1:10249"),
        },
    ),
];

/// `managedNodeChecks`: a managed platform's worker node section - the kubelet's files
/// where that platform's nodes keep them, and the kubelet's configuration.
const fn managed_node_checks(
    kubeconfig: &'static str,
    config: &'static str,
) -> [(&'static str, CheckWords); 13] {
    [
        (
            "3.1.1",
            node_file(KUBELET_KUBECONFIG_644, "chmod 644", kubeconfig),
        ),
        (
            "3.1.2",
            node_file(KUBELET_KUBECONFIG_OWNER, OWNED_BY_ROOT, kubeconfig),
        ),
        ("3.1.3", node_file(KUBELET_CONFIG_644, "chmod 644", config)),
        (
            "3.1.4",
            node_file(KUBELET_CONFIG_OWNER, OWNED_BY_ROOT, config),
        ),
        ("3.2.1", KUBELET_CHECKS.anonymous_auth),
        ("3.2.2", KUBELET_CHECKS.authorization_mode),
        ("3.2.3", KUBELET_CHECKS.client_ca),
        ("3.2.4", KUBELET_CHECKS.read_only_port),
        ("3.2.5", KUBELET_CHECKS.streaming_idle_timeout),
        ("3.2.6", KUBELET_CHECKS.iptables_util_chains),
        ("3.2.7", KUBELET_CHECKS.event_record_qps),
        ("3.2.8", KUBELET_CHECKS.rotate_certificates),
        ("3.2.9", KUBELET_CHECKS.rotate_server_certificates),
    ]
}

/// `EKS_CHECKS`.
static EKS_CHECKS: [(&str, CheckWords); 13] = managed_node_checks(
    "/var/lib/kubelet/kubeconfig",
    "/etc/kubernetes/kubelet/config.json",
);

/// `AKS_CHECKS`.
static AKS_CHECKS: [(&str, CheckWords); 13] = managed_node_checks(
    "/var/lib/kubelet/kubeconfig",
    "/etc/default/kubeletconfig.json",
);

/// `GKE_CHECKS`: the CIS GKE Benchmark scores the kubelet's files on the node; GKE sets
/// the rest.
static GKE_CHECKS: [(&str, CheckWords); 4] = {
    let all = managed_node_checks(
        "/var/lib/kubelet/kubeconfig",
        "/home/kubernetes/kubelet-config.yaml",
    );
    [all[0], all[1], all[2], all[3]]
};

/// `CHECKS_BY_FAMILY`: each family's checks, by number.
fn checks_by_family(family: NodeBenchmarkFamily) -> &'static [(&'static str, CheckWords)] {
    match family {
        NodeBenchmarkFamily::Cis => &CIS_CHECKS,
        NodeBenchmarkFamily::Eks => &EKS_CHECKS,
        NodeBenchmarkFamily::Gke => &GKE_CHECKS,
        NodeBenchmarkFamily::Aks => &AKS_CHECKS,
    }
}

/// `CHECKS_BY_FAMILY[family][checkId]`: the words of a check the catalog names.
fn get_check_words(family: NodeBenchmarkFamily, check_id: &str) -> Option<NodeBenchmarkCheckWords> {
    checks_by_family(family)
        .iter()
        .find(|(id, _)| *id == check_id)
        .map(|(_, words)| words.words())
}

// ---------------------------------------------------------------------------
// Sections: what each looks at
// ---------------------------------------------------------------------------

/// `NodeBenchmarkSection`: a section of a benchmark, and what its controls look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeBenchmarkSection {
    /// `id`: the section's number, "1.1", "4.2", "3.1".
    pub id: &'static str,
    /// `description`: what its controls look at, in a sentence - each of its controls
    /// says it.
    pub description: &'static str,
    /// `isControlPlane`: read on a control plane node - the API server's, etcd's and
    /// their files.
    pub is_control_plane: bool,
}

/// `CIS_SECTIONS`.
static CIS_SECTIONS: [NodeBenchmarkSection; 8] = [
    NodeBenchmarkSection {
        id: "1.1",
        description: "The control plane's manifests, kubeconfig files and certificates, on each control plane node.",
        is_control_plane: true,
    },
    NodeBenchmarkSection {
        id: "1.2",
        description: "The API server's flags, as it runs on each control plane node.",
        is_control_plane: true,
    },
    NodeBenchmarkSection {
        id: "1.3",
        description: "The controller manager's flags, as it runs on each control plane node.",
        is_control_plane: true,
    },
    NodeBenchmarkSection {
        id: "1.4",
        description: "The scheduler's flags, as it runs on each control plane node.",
        is_control_plane: true,
    },
    NodeBenchmarkSection {
        id: "2",
        description: "etcd's flags, as it runs on each node that runs it.",
        is_control_plane: true,
    },
    NodeBenchmarkSection {
        id: "4.1",
        description: "The kubelet's service, kubeconfig and configuration files, on each node.",
        is_control_plane: false,
    },
    NodeBenchmarkSection {
        id: "4.2",
        description: "The kubelet's configuration and flags, on each node.",
        is_control_plane: false,
    },
    NodeBenchmarkSection {
        id: "4.3",
        description: "kube-proxy's configuration, on each node.",
        is_control_plane: false,
    },
];

/// `MANAGED_SECTIONS`.
static MANAGED_SECTIONS: [NodeBenchmarkSection; 2] = [
    NodeBenchmarkSection {
        id: "3.1",
        description: "The kubelet's kubeconfig and configuration files, on each worker node.",
        is_control_plane: false,
    },
    NodeBenchmarkSection {
        id: "3.2",
        description: "The kubelet's configuration and flags, on each worker node.",
        is_control_plane: false,
    },
];

/// `getNodeBenchmarkSections`: a family's sections, in its benchmark's order.
pub fn get_node_benchmark_sections(family: NodeBenchmarkFamily) -> &'static [NodeBenchmarkSection] {
    if family == NodeBenchmarkFamily::Cis {
        &CIS_SECTIONS
    } else {
        &MANAGED_SECTIONS
    }
}

/// `getNodeBenchmarkSection`: the section a check is in - the longest section number its
/// own begins with.
pub fn get_node_benchmark_section(
    family: NodeBenchmarkFamily,
    check_id: &str,
) -> Option<NodeBenchmarkSection> {
    let mut found: Option<NodeBenchmarkSection> = None;
    for section in get_node_benchmark_sections(family) {
        if check_id.starts_with(&format!("{}.", section.id))
            && found.is_none_or(|found| section.id.len() > found.id.len())
        {
            found = Some(*section);
        }
    }
    found
}

// ---------------------------------------------------------------------------
// A control as the page reads it
// ---------------------------------------------------------------------------

/// `NodeBenchmarkControlInfo`: a node or control plane control, as the page reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeBenchmarkControlInfo {
    /// `family`.
    pub family: NodeBenchmarkFamily,
    /// `checkId`: the benchmark's own number, "1.2.15", "3.2.1".
    pub check_id: String,
    /// `requirement`: the requirement it is scored under, "1.2.15", "EKS 3.2.1".
    pub requirement: String,
    /// `title`.
    pub title: String,
    /// `description`.
    pub description: String,
    /// `fix`.
    pub fix: NodeBenchmarkFix,
    /// `isControlPlane`.
    pub is_control_plane: bool,
}

/// `UNNAMED_TITLE`: a check kube-bench scored that this catalog does not name - its
/// number, no fix.
const UNNAMED_TITLE: &str = "Checked by kube-bench";

/// `UNNAMED_DESCRIPTION`.
const UNNAMED_DESCRIPTION: &str =
    "A control of the benchmark kube-bench ran, which OneUptime does not describe yet.";

/// `getNodeBenchmarkControlInfo`: a check of a family's benchmark, with the catalog's
/// words, or kube-bench's number alone for a check the catalog does not name.
pub fn get_node_benchmark_control_info(
    family: NodeBenchmarkFamily,
    check_id: &str,
) -> NodeBenchmarkControlInfo {
    let words = get_check_words(family, check_id);
    let section = get_node_benchmark_section(family, check_id);
    NodeBenchmarkControlInfo {
        family,
        check_id: check_id.to_string(),
        requirement: get_node_benchmark_requirement(family, check_id),
        title: words
            .as_ref()
            .map_or(UNNAMED_TITLE, |words| words.title.as_str())
            .to_string(),
        description: if words.is_some() {
            section
                .map_or("", |section| section.description)
                .to_string()
        } else {
            UNNAMED_DESCRIPTION.to_string()
        },
        fix: words.map(|words| words.fix).unwrap_or_default(),
        is_control_plane: section.is_some_and(|section| section.is_control_plane),
    }
}

/// `findNodeBenchmarkControlInfo`: the info of a requirement a node control is scored
/// under, or `None` for any other.
pub fn find_node_benchmark_control_info(requirement: &str) -> Option<NodeBenchmarkControlInfo> {
    read_node_benchmark_requirement(requirement)
        .map(|(family, check_id)| get_node_benchmark_control_info(family, &check_id))
}

/// `getNamedNodeBenchmarkChecks`: every check a family's benchmark scores that this
/// catalog names, in its order.
pub fn get_named_node_benchmark_checks(family: NodeBenchmarkFamily) -> Vec<String> {
    sort_check_ids(checks_by_family(family).iter().map(|(id, _)| *id))
}

#[cfg(test)]
mod tests;
