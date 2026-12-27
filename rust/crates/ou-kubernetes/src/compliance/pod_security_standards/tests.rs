//! Node's `PodSecurityStandards.test.ts`: every Pod Security Standards control (#9627),
//! against pods as the agent reports them - one that meets it, one that fails it and
//! how, and each exemption the standard makes (the Kubernetes version a control or a
//! value arrived in, Windows pods, and pods in their own user namespace) or, for a
//! control the standard makes none for, that the others' do not reach it.
//!
//! A pod's spec is read as Node's tests read it (`readPodSecurity`), into the block the
//! inventory stores, and back (`toPodSecurity`), as the scoring reads it.

use super::*;
use crate::plain::Plain;
use crate::pod_security::{read_pod_security, to_pod_security};
use serde_json::{json, Map, Value};

/// `meetsPodSecurityLevel`.
fn meets_pod_security_level(pod: &PodSecurity, options: &PodSecurityOptions) -> bool {
    evaluate_pod_security(pod, options).is_empty()
}

const fn v1(minor: u32) -> KubernetesVersion {
    KubernetesVersion::one(minor)
}

const V1_31: KubernetesVersion = v1(31);
const V1_33: KubernetesVersion = v1(33);
const V1_34: KubernetesVersion = v1(34);
const V1_35: KubernetesVersion = v1(35);
const V1_36: KubernetesVersion = v1(36);
const V1_37: KubernetesVersion = v1(37);

const BASELINE: PodSecurityLevel = PodSecurityLevel::Baseline;
const RESTRICTED: PodSecurityLevel = PodSecurityLevel::Restricted;

/// `readPodSecurity(spec, annotations)`, as the scoring reads the stored block back.
fn read_with(spec: &Value, annotations: &Map<String, Value>) -> Result<PodSecurity, String> {
    to_pod_security(&read_pod_security(&Plain::from_json(spec), annotations))
        .ok_or_else(|| format!("the block of {spec} does not read back"))
}

/// `readPodSecurity(spec)`.
fn read(spec: &Value) -> Result<PodSecurity, String> {
    read_with(spec, &Map::new())
}

/// `check`'s options: the level (Restricted), the version (1.37) and the annotations.
#[derive(Debug, Clone)]
struct Options {
    level: PodSecurityLevel,
    version: KubernetesVersion,
    annotations: Map<String, Value>,
}

fn options() -> Options {
    Options {
        level: RESTRICTED,
        version: V1_37,
        annotations: Map::new(),
    }
}

impl Options {
    fn level(mut self, level: PodSecurityLevel) -> Self {
        self.level = level;
        self
    }

    fn version(mut self, version: KubernetesVersion) -> Self {
        self.version = version;
        self
    }

    fn annotations(mut self, annotations: &[(&str, &str)]) -> Self {
        for (key, value) in annotations {
            self.annotations.insert((*key).to_string(), json!(value));
        }
        self
    }
}

/// `check`: what a pod with this spec (and these annotations) fails a control by, as JSON.
fn check(control: PodSecurityControl, spec: &Value, options: Options) -> Result<Value, String> {
    let pod = read_with(spec, &options.annotations)?;
    let details = check_pod_security_control(
        control,
        &pod,
        &PodSecurityOptions {
            level: options.level,
            version: options.version,
        },
    );
    to_json(&details)
}

/// How many details `check` finds (`toHaveLength`).
fn count(control: PodSecurityControl, spec: &Value, options: Options) -> Result<usize, String> {
    check(control, spec, options)?
        .as_array()
        .map(Vec::len)
        .ok_or_else(|| "the details are a list".to_string())
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

/// `{ ...base, ...over }`.
fn spread(base: Value, over: Value) -> Value {
    match (base, over) {
        (Value::Object(mut base), Value::Object(over)) => {
            base.extend(over);
            Value::Object(base)
        }
        (base, _) => base,
    }
}

/// `oneContainer(container, pod)`: a pod of one container, with a container security
/// context.
fn one_container(container: Value, pod: Value) -> Value {
    let container = spread(
        json!({ "name": "app", "image": "ghcr.io/acme/app:1.0" }),
        container,
    );
    spread(pod, json!({ "containers": [container] }))
}

/// `HARDENED`: a pod hardened to Restricted - it passes every control, at every level.
fn hardened() -> Value {
    json!({
        "securityContext": {
            "runAsNonRoot": true,
            "runAsUser": 10001,
            "seccompProfile": { "type": "RuntimeDefault" },
        },
        "containers": [
            {
                "name": "api",
                "image": "ghcr.io/acme/api:2.4.1",
                "ports": [{ "containerPort": 8080 }],
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "capabilities": { "drop": ["ALL"], "add": ["NET_BIND_SERVICE"] },
                    "readOnlyRootFilesystem": true,
                },
                "livenessProbe": { "httpGet": { "path": "/healthz", "port": 8080 } },
            },
        ],
        "initContainers": [
            {
                "name": "migrate",
                "image": "ghcr.io/acme/api:2.4.1",
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "capabilities": { "drop": ["ALL"] },
                },
            },
        ],
        "volumes": [
            { "name": "tmp", "emptyDir": {} },
            { "name": "config", "configMap": { "name": "api" } },
            { "name": "data", "persistentVolumeClaim": { "claimName": "api-data" } },
            {
                "name": "kube-api-access-x8k2v",
                "projected": { "sources": [{ "serviceAccountToken": { "path": "token" } }] },
            },
        ],
    })
}

/// `WINDOWS`: a Windows pod, as the standard reads spec.os.name.
fn windows() -> Value {
    json!({ "os": { "name": "windows" } })
}

/// `OWN_USER_NAMESPACE`: a Linux pod in its own user namespace.
fn own_user_namespace() -> Value {
    json!({ "hostUsers": false })
}

fn empty() -> Value {
    json!({})
}

mod the_standards_controls {
    use super::*;

    #[test]
    fn baseline_has_twelve_controls_and_restricted_six_more_in_the_standards_order(
    ) -> Result<(), String> {
        assert_eq!(BASELINE_CONTROLS.len(), 12);
        assert_eq!(RESTRICTED_ONLY_CONTROLS.len(), 6);
        assert_eq!(
            get_pod_security_controls(BASELINE, &V1_37),
            BASELINE_CONTROLS.to_vec()
        );
        let mut all = BASELINE_CONTROLS.to_vec();
        all.extend(RESTRICTED_ONLY_CONTROLS);
        assert_eq!(get_pod_security_controls(RESTRICTED, &V1_37), all);
        Ok(())
    }

    #[test]
    fn host_probes_lifecycle_hooks_is_a_control_from_kubernetes_1_34() -> Result<(), String> {
        assert!(
            !get_pod_security_controls(BASELINE, &V1_33).contains(&PodSecurityControl::HostProbes)
        );
        assert!(
            get_pod_security_controls(BASELINE, &V1_34).contains(&PodSecurityControl::HostProbes)
        );
        assert_eq!(get_pod_security_controls(RESTRICTED, &V1_33).len(), 17);
        Ok(())
    }

    #[test]
    fn the_restricted_controls_start_at_the_versions_the_standard_gives_them() -> Result<(), String>
    {
        assert!(!get_pod_security_controls(RESTRICTED, &v1(22))
            .contains(&PodSecurityControl::RunningAsNonRootUser));
        assert!(!get_pod_security_controls(RESTRICTED, &v1(21))
            .contains(&PodSecurityControl::CapabilitiesRestricted));
        assert!(!get_pod_security_controls(RESTRICTED, &v1(18))
            .contains(&PodSecurityControl::SeccompRestricted));
        Ok(())
    }

    #[test]
    fn a_pod_hardened_to_restricted_meets_both_levels() -> Result<(), String> {
        for level in [BASELINE, RESTRICTED] {
            assert_eq!(
                evaluate_pod_security(
                    &read(&hardened())?,
                    &PodSecurityOptions {
                        level,
                        version: V1_37,
                    },
                ),
                Vec::new(),
                "{level:?}"
            );
        }
        Ok(())
    }
}

mod host_process {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::HostProcess;

    #[test]
    fn passes_a_pod_that_sets_host_process_false_or_not_at_all() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &spread(
                    windows(),
                    json!({
                        "securityContext": { "windowsOptions": { "hostProcess": false } },
                        "containers": [{ "name": "w" }],
                    }),
                ),
                options(),
            )?,
            json!([])
        );
        assert_eq!(check(CONTROL, &hardened(), options())?, json!([]));
        Ok(())
    }

    #[test]
    fn fails_a_host_process_pod_and_each_host_process_container_ephemeral_ones_too(
    ) -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &spread(
                    windows(),
                    json!({
                        "hostNetwork": true,
                        "securityContext": {
                            "windowsOptions": {
                                "hostProcess": true,
                                "runAsUserName": "NT AUTHORITY\\SYSTEM",
                            },
                        },
                        "containers": [{ "name": "calico-node-windows" }],
                        "ephemeralContainers": [
                            {
                                "name": "debugger",
                                "securityContext": { "windowsOptions": { "hostProcess": true } },
                            },
                        ],
                    }),
                ),
                options(),
            )?,
            json!([
                { "field": "securityContext.windowsOptions.hostProcess", "value": "true" },
                {
                    "container": "debugger",
                    "field": "securityContext.windowsOptions.hostProcess",
                    "value": "true",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn the_windows_exemptions_of_the_linux_only_controls_do_not_reach_it() -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "windowsOptions": { "hostProcess": true } } }),
                    windows(),
                ),
                options().level(BASELINE),
            )?,
            1
        );
        Ok(())
    }
}

mod host_namespaces {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::HostNamespaces;

    #[test]
    fn passes_a_pod_that_shares_none_of_the_hosts_namespaces() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(empty(), json!({ "hostNetwork": false, "hostPID": false })),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_each_namespace_a_pod_shares_with_the_host() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    empty(),
                    json!({ "hostNetwork": true, "hostPID": true, "hostIPC": true }),
                ),
                options(),
            )?,
            json!([
                { "field": "hostNetwork", "value": "true" },
                { "field": "hostPID", "value": "true" },
                { "field": "hostIPC", "value": "true" },
            ])
        );
        Ok(())
    }

    #[test]
    fn a_pod_in_its_own_user_namespace_is_still_held_to_it() -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &one_container(
                    empty(),
                    spread(own_user_namespace(), json!({ "hostNetwork": true })),
                ),
                options().level(BASELINE).version(V1_37),
            )?,
            1
        );
        Ok(())
    }
}

mod privileged_containers {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::PrivilegedContainers;

    #[test]
    fn passes_containers_that_are_not_privileged() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "privileged": false } }),
                    empty()
                ),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_kube_proxys_privileged_container_and_a_privileged_init_container() -> Result<(), String>
    {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "hostNetwork": true,
                    "containers": [
                        { "name": "kube-proxy", "securityContext": { "privileged": true } },
                    ],
                    "initContainers": [
                        { "name": "mount-cgroup", "securityContext": { "privileged": true } },
                    ],
                }),
                options(),
            )?,
            json!([
                {
                    "container": "kube-proxy",
                    "field": "securityContext.privileged",
                    "value": "true",
                },
                {
                    "container": "mount-cgroup",
                    "field": "securityContext.privileged",
                    "value": "true",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn a_windows_pod_or_one_in_its_own_user_namespace_is_still_held_to_it() -> Result<(), String> {
        for pod in [windows(), own_user_namespace()] {
            assert_eq!(
                count(
                    CONTROL,
                    &one_container(
                        json!({ "securityContext": { "privileged": true } }),
                        pod.clone()
                    ),
                    options(),
                )?,
                1,
                "{pod}"
            );
        }
        Ok(())
    }
}

mod capabilities_baseline {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::Capabilities;

    #[test]
    fn passes_added_capabilities_from_the_allowed_list() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "securityContext": {
                            "capabilities": { "add": ["NET_BIND_SERVICE", "CHOWN", "SETUID"] },
                        },
                    }),
                    empty(),
                ),
                options().level(BASELINE),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_ciliums_agent_by_the_capabilities_beyond_the_list_and_only_those() -> Result<(), String>
    {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "name": "cilium-agent",
                        "securityContext": {
                            "capabilities": {
                                "add": ["CHOWN", "KILL", "NET_ADMIN", "NET_RAW", "SYS_ADMIN"],
                                "drop": ["ALL"],
                            },
                        },
                    }),
                    empty(),
                ),
                options().level(BASELINE),
            )?,
            json!([
                {
                    "container": "cilium-agent",
                    "field": "securityContext.capabilities.add",
                    "value": "NET_ADMIN, NET_RAW, SYS_ADMIN",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn names_a_capability_exactly_as_the_standard_does_cap_prefixed_ones_are_not_on_its_list(
    ) -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "capabilities": { "add": ["CAP_CHOWN"] } } }),
                    empty(),
                ),
                options().level(BASELINE),
            )?,
            1
        );
        Ok(())
    }

    #[test]
    fn a_windows_pod_is_still_held_to_baselines_capabilities() -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "capabilities": { "add": ["SYS_ADMIN"] } } }),
                    windows(),
                ),
                options().level(BASELINE),
            )?,
            1
        );
        Ok(())
    }
}

mod host_path_volumes {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::HostPathVolumes;

    #[test]
    fn passes_a_pod_whose_volumes_are_claims_config_maps_and_empty_dirs() -> Result<(), String> {
        assert_eq!(check(CONTROL, &hardened(), options())?, json!([]));
        Ok(())
    }

    #[test]
    fn fails_each_host_path_volume_with_its_path() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [{ "name": "fluent-bit" }],
                    "volumes": [
                        { "name": "varlog", "hostPath": { "path": "/var/log" } },
                        {
                            "name": "machine-id",
                            "hostPath": { "path": "/etc/machine-id", "type": "File" },
                        },
                        { "name": "config", "configMap": { "name": "fluent-bit" } },
                    ],
                }),
                options(),
            )?,
            json!([
                { "volume": "varlog", "field": "hostPath", "value": "/var/log" },
                { "volume": "machine-id", "field": "hostPath", "value": "/etc/machine-id" },
            ])
        );
        Ok(())
    }

    #[test]
    fn no_exemption_reaches_it() -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &spread(
                    spread(own_user_namespace(), windows()),
                    json!({
                        "containers": [{ "name": "c" }],
                        "volumes": [{ "name": "host", "hostPath": { "path": "C:\\" } }],
                    }),
                ),
                options(),
            )?,
            1
        );
        Ok(())
    }
}

mod host_ports {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::HostPorts;

    #[test]
    fn passes_container_ports_with_no_host_port_or_host_port_0() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "ports": [
                            { "containerPort": 8080 },
                            { "containerPort": 9090, "hostPort": 0 },
                        ],
                    }),
                    empty(),
                ),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_a_container_that_binds_ports_on_the_node() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "name": "ingress-nginx",
                        "ports": [
                            { "containerPort": 80, "hostPort": 80 },
                            { "containerPort": 443, "hostPort": 443 },
                        ],
                    }),
                    empty(),
                ),
                options(),
            )?,
            json!([
                {
                    "container": "ingress-nginx",
                    "field": "ports[*].hostPort",
                    "value": "80, 443",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn no_exemption_reaches_it() -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &one_container(
                    json!({ "ports": [{ "containerPort": 53, "hostPort": 53 }] }),
                    windows(),
                ),
                options(),
            )?,
            1
        );
        Ok(())
    }
}

mod host_probes_lifecycle_hooks {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::HostProbes;

    fn probing_the_node() -> Value {
        one_container(
            json!({
                "livenessProbe": {
                    "httpGet": { "host": "127.0.0.1", "path": "/healthz", "port": 9879 },
                },
                "lifecycle": { "preStop": { "tcpSocket": { "host": "10.0.0.1", "port": 22 } } },
            }),
            empty(),
        )
    }

    #[test]
    fn passes_probes_and_hooks_that_reach_the_pod_itself() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "readinessProbe": { "httpGet": { "path": "/ready", "port": 8080, "host": "" } },
                        "startupProbe": { "tcpSocket": { "port": 8080 } },
                    }),
                    empty(),
                ),
                options().version(V1_34),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_each_probe_and_hook_that_names_a_host_from_kubernetes_1_34() -> Result<(), String> {
        assert_eq!(
            check(CONTROL, &probing_the_node(), options().version(V1_34))?,
            json!([
                {
                    "container": "app",
                    "field": "livenessProbe.httpGet.host",
                    "value": "127.0.0.1",
                },
                {
                    "container": "app",
                    "field": "lifecycle.preStop.tcpSocket.host",
                    "value": "10.0.0.1",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn is_not_part_of_the_standard_before_1_34_so_a_1_33_clusters_probes_pass() -> Result<(), String>
    {
        assert_eq!(
            check(CONTROL, &probing_the_node(), options().version(V1_33))?,
            json!([])
        );
        for level in [PodSecurityLevel::Baseline, PodSecurityLevel::Restricted] {
            assert_eq!(PodSecurityLevel::parse(level.as_str()), Some(level));
        }
        assert_eq!(PodSecurityLevel::parse("Unknown"), None);
        assert_eq!(
            evaluate_pod_security(
                &read(&probing_the_node())?,
                &PodSecurityOptions {
                    level: BASELINE,
                    version: V1_33,
                },
            ),
            Vec::new()
        );
        Ok(())
    }

    #[test]
    fn reads_the_containers_and_init_containers_the_standard_lists() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [{ "name": "app" }],
                    "initContainers": [
                        {
                            "name": "wait",
                            "startupProbe": { "tcpSocket": { "host": "db", "port": 5432 } },
                        },
                    ],
                }),
                options().version(V1_37),
            )?,
            json!([{ "container": "wait", "field": "startupProbe.tcpSocket.host", "value": "db" }])
        );
        Ok(())
    }
}

mod app_armor {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::AppArmor;

    #[test]
    fn passes_runtime_default_localhost_and_the_same_in_the_annotation() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "securityContext": {
                            "appArmorProfile": {
                                "type": "Localhost",
                                "localhostProfile": "k8s-nginx",
                            },
                        },
                    }),
                    json!({ "securityContext": { "appArmorProfile": { "type": "RuntimeDefault" } } }),
                ),
                options().annotations(&[
                    (
                        "container.apparmor.security.beta.kubernetes.io/app",
                        "localhost/k8s-nginx",
                    ),
                    (
                        "container.apparmor.security.beta.kubernetes.io/sidecar",
                        "runtime/default",
                    ),
                ]),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_an_unconfined_profile_set_by_the_field_or_by_the_annotation() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "appArmorProfile": { "type": "Unconfined" } } }),
                    empty(),
                ),
                options().annotations(&[(
                    "container.apparmor.security.beta.kubernetes.io/app",
                    "unconfined",
                )]),
            )?,
            json!([
                {
                    "container": "app",
                    "field": "securityContext.appArmorProfile.type",
                    "value": "Unconfined",
                },
                {
                    "field": "metadata.annotations[\"container.apparmor.security.beta.kubernetes.io/app\"]",
                    "value": "unconfined",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn no_exemption_reaches_it() -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &one_container(
                    empty(),
                    spread(
                        own_user_namespace(),
                        json!({ "securityContext": { "appArmorProfile": { "type": "Unconfined" } } }),
                    ),
                ),
                options(),
            )?,
            1
        );
        Ok(())
    }
}

mod se_linux {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::SELinux;

    #[test]
    fn passes_the_allowed_types_and_a_level() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "seLinuxOptions": { "type": "container_init_t" } } }),
                    json!({
                        "securityContext": {
                            "seLinuxOptions": { "type": "container_t", "level": "s0:c123,c456" },
                        },
                    }),
                ),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_another_type_and_any_user_or_role() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "name": "cilium-agent",
                        "securityContext": {
                            "seLinuxOptions": {
                                "level": "s0",
                                "type": "spc_t",
                                "user": "system_u",
                                "role": "system_r",
                            },
                        },
                    }),
                    empty(),
                ),
                options(),
            )?,
            json!([
                {
                    "container": "cilium-agent",
                    "field": "securityContext.seLinuxOptions.type",
                    "value": "spc_t",
                },
                {
                    "container": "cilium-agent",
                    "field": "securityContext.seLinuxOptions.user",
                    "value": "system_u",
                },
                {
                    "container": "cilium-agent",
                    "field": "securityContext.seLinuxOptions.role",
                    "value": "system_r",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn allows_container_engine_t_from_kubernetes_1_31_and_not_before() -> Result<(), String> {
        let engine = one_container(
            empty(),
            json!({ "securityContext": { "seLinuxOptions": { "type": "container_engine_t" } } }),
        );

        assert_eq!(
            check(CONTROL, &engine, options().version(V1_31))?,
            json!([])
        );
        assert_eq!(
            check(CONTROL, &engine, options().version(v1(30)))?,
            json!([{ "field": "securityContext.seLinuxOptions.type", "value": "container_engine_t" }])
        );
        Ok(())
    }
}

mod proc_mount_type {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::ProcMount;

    fn unmasked() -> Value {
        one_container(
            json!({ "securityContext": { "procMount": "Unmasked" } }),
            empty(),
        )
    }

    #[test]
    fn passes_the_default_proc_mount() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "procMount": "Default" } }),
                    empty()
                ),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_an_unmasked_proc() -> Result<(), String> {
        assert_eq!(
            check(CONTROL, &unmasked(), options().level(BASELINE))?,
            json!([{ "container": "app", "field": "securityContext.procMount", "value": "Unmasked" }])
        );
        Ok(())
    }

    #[test]
    fn baseline_lets_a_pod_in_its_own_user_namespace_unmask_it_from_1_36_restricted_never_does(
    ) -> Result<(), String> {
        let in_own_namespace = spread(unmasked(), own_user_namespace());

        assert_eq!(
            check(
                CONTROL,
                &in_own_namespace,
                options().level(BASELINE).version(V1_36),
            )?,
            json!([])
        );
        assert_eq!(
            count(
                CONTROL,
                &in_own_namespace,
                options().level(RESTRICTED).version(V1_36),
            )?,
            1
        );
        // Before user namespaces were generally available, nothing is relaxed.
        assert_eq!(
            count(
                CONTROL,
                &in_own_namespace,
                options().level(BASELINE).version(V1_35),
            )?,
            1
        );
        Ok(())
    }
}

mod seccomp_baseline {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::Seccomp;

    #[test]
    fn passes_a_pod_that_sets_no_profile_or_an_allowed_one() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(empty(), empty()),
                options().level(BASELINE)
            )?,
            json!([])
        );
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({
                        "securityContext": {
                            "seccompProfile": {
                                "type": "Localhost",
                                "localhostProfile": "profiles/audit.json",
                            },
                        },
                    }),
                    empty(),
                ),
                options().level(BASELINE),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_an_unconfined_profile_on_the_pod_or_a_container() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "seccompProfile": { "type": "Unconfined" } } }),
                    json!({ "securityContext": { "seccompProfile": { "type": "Unconfined" } } }),
                ),
                options().level(BASELINE),
            )?,
            json!([
                { "field": "securityContext.seccompProfile.type", "value": "Unconfined" },
                {
                    "container": "app",
                    "field": "securityContext.seccompProfile.type",
                    "value": "Unconfined",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn baselines_seccomp_holds_a_windows_pod_too_only_restricteds_is_linux_only(
    ) -> Result<(), String> {
        assert_eq!(
            count(
                CONTROL,
                &one_container(
                    json!({ "securityContext": { "seccompProfile": { "type": "Unconfined" } } }),
                    windows(),
                ),
                options().level(BASELINE),
            )?,
            1
        );
        Ok(())
    }
}

mod sysctls {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::Sysctls;

    fn with_sysctls(names: &[&str]) -> Value {
        let sysctls: Vec<Value> = names
            .iter()
            .map(|name| json!({ "name": name, "value": "1" }))
            .collect();
        one_container(
            empty(),
            json!({ "securityContext": { "sysctls": sysctls } }),
        )
    }

    #[test]
    fn passes_the_safe_sysctls() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &with_sysctls(&[
                    "net.ipv4.ip_unprivileged_port_start",
                    "kernel.shm_rmid_forced"
                ]),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_the_ones_that_are_not_namespaced_or_not_isolated_from_other_pods() -> Result<(), String>
    {
        assert_eq!(
            check(
                CONTROL,
                &with_sysctls(&[
                    "net.ipv4.tcp_syncookies",
                    "kernel.msgmax",
                    "vm.max_map_count"
                ]),
                options(),
            )?,
            json!([{ "field": "securityContext.sysctls", "value": "kernel.msgmax, vm.max_map_count" }])
        );
        Ok(())
    }

    #[test]
    fn takes_each_sysctl_from_the_version_it_joined_the_safe_list() -> Result<(), String> {
        assert!(!is_safe_sysctl("net.ipv4.tcp_keepalive_time", &v1(28)));
        assert!(is_safe_sysctl("net.ipv4.tcp_keepalive_time", &v1(29)));
        assert!(!is_safe_sysctl("net.ipv4.ip_local_reserved_ports", &v1(26)));
        assert!(is_safe_sysctl("net.ipv4.ip_local_reserved_ports", &v1(27)));
        assert!(!is_safe_sysctl("net.ipv4.tcp_rmem", &V1_31));
        assert!(is_safe_sysctl("net.ipv4.tcp_rmem", &v1(32)));
        assert!(!is_safe_sysctl("net.ipv4.tcp_notsent_lowat", &v1(36)));
        assert!(is_safe_sysctl("net.ipv4.tcp_notsent_lowat", &V1_37));
        assert_eq!(
            count(
                CONTROL,
                &with_sysctls(&["net.ipv4.tcp_wmem"]),
                options().version(V1_31)
            )?,
            1
        );
        assert_eq!(
            check(
                CONTROL,
                &with_sysctls(&["net.ipv4.tcp_wmem"]),
                options().version(V1_37)
            )?,
            json!([])
        );
        Ok(())
    }
}

mod volume_types_restricted {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::VolumeTypes;

    #[test]
    fn passes_the_eight_volume_sources_the_standard_permits() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [{ "name": "c" }],
                    "volumes": [
                        { "name": "a", "configMap": { "name": "a" } },
                        { "name": "b", "csi": { "driver": "secrets-store.csi.k8s.io" } },
                        { "name": "c", "downwardAPI": { "items": [] } },
                        { "name": "d", "emptyDir": { "medium": "Memory" } },
                        { "name": "e", "ephemeral": { "volumeClaimTemplate": {} } },
                        { "name": "f", "persistentVolumeClaim": { "claimName": "f" } },
                        { "name": "g", "projected": { "sources": [] } },
                        { "name": "h", "secret": { "secretName": "h" } },
                    ],
                }),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_every_other_source_a_host_path_and_an_nfs_share_among_them() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [{ "name": "c" }],
                    "volumes": [
                        { "name": "logs", "hostPath": { "path": "/var/log" } },
                        { "name": "share", "nfs": { "server": "10.0.0.5", "path": "/exports" } },
                        { "name": "tmp", "emptyDir": {} },
                    ],
                }),
                options(),
            )?,
            json!([
                { "volume": "logs", "field": "hostPath" },
                { "volume": "share", "field": "nfs" },
            ])
        );
        Ok(())
    }

    #[test]
    fn is_not_part_of_baseline() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [{ "name": "c" }],
                    "volumes": [{ "name": "share", "nfs": { "server": "s", "path": "/" } }],
                }),
                options().level(BASELINE),
            )?,
            json!([])
        );
        Ok(())
    }
}

mod privilege_escalation_restricted {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::PrivilegeEscalation;

    #[test]
    fn passes_containers_that_set_allow_privilege_escalation_to_false() -> Result<(), String> {
        assert_eq!(check(CONTROL, &hardened(), options())?, json!([]));
        Ok(())
    }

    #[test]
    fn fails_a_container_that_allows_it_and_one_that_does_not_say() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [
                        { "name": "app", "securityContext": { "allowPrivilegeEscalation": true } },
                        { "name": "sidecar" },
                    ],
                }),
                options(),
            )?,
            json!([
                {
                    "container": "app",
                    "field": "securityContext.allowPrivilegeEscalation",
                    "value": "true",
                },
                {
                    "container": "sidecar",
                    "field": "securityContext.allowPrivilegeEscalation",
                    "isNotSet": true,
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn exempts_a_windows_pod_from_1_25() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(empty(), windows()),
                options().version(V1_31)
            )?,
            json!([])
        );
        assert_eq!(
            count(
                CONTROL,
                &one_container(empty(), windows()),
                options().version(v1(24))
            )?,
            1
        );
        Ok(())
    }
}

mod running_as_non_root_restricted {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::RunningAsNonRoot;

    #[test]
    fn passes_run_as_non_root_on_the_pod_or_on_every_container() -> Result<(), String> {
        assert_eq!(check(CONTROL, &hardened(), options())?, json!([]));
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [
                        { "name": "a", "securityContext": { "runAsNonRoot": true } },
                        { "name": "b", "securityContext": { "runAsNonRoot": true } },
                    ],
                }),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_a_container_that_leaves_it_unset_when_the_pod_does_not_set_it_and_one_that_sets_it_false(
    ) -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [
                        { "name": "a", "securityContext": { "runAsNonRoot": true } },
                        { "name": "b" },
                    ],
                }),
                options(),
            )?,
            json!([{ "container": "b", "field": "securityContext.runAsNonRoot", "isNotSet": true }])
        );
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "securityContext": { "runAsNonRoot": true },
                    "containers": [{ "name": "a", "securityContext": { "runAsNonRoot": false } }],
                }),
                options(),
            )?,
            json!([{ "container": "a", "field": "securityContext.runAsNonRoot", "value": "false" }])
        );
        Ok(())
    }

    #[test]
    fn fails_a_pod_that_sets_it_false_whatever_its_containers_say() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "securityContext": { "runAsNonRoot": false },
                    "containers": [{ "name": "a", "securityContext": { "runAsNonRoot": true } }],
                }),
                options(),
            )?,
            json!([{ "field": "securityContext.runAsNonRoot", "value": "false" }])
        );
        Ok(())
    }

    #[test]
    fn exempts_a_pod_in_its_own_user_namespace_from_1_36_and_a_windows_pod_not_at_all(
    ) -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &one_container(empty(), own_user_namespace()),
                options().version(V1_36),
            )?,
            json!([])
        );
        assert_eq!(
            count(
                CONTROL,
                &one_container(empty(), own_user_namespace()),
                options().version(V1_35),
            )?,
            1
        );
        assert_eq!(
            count(CONTROL, &one_container(empty(), windows()), options())?,
            1
        );
        Ok(())
    }
}

mod running_as_non_root_user_restricted {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::RunningAsNonRootUser;

    #[test]
    fn passes_a_non_zero_user_or_none() -> Result<(), String> {
        assert_eq!(check(CONTROL, &hardened(), options())?, json!([]));
        assert_eq!(
            check(CONTROL, &one_container(empty(), empty()), options())?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_user_0_on_the_pod_or_a_container() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "securityContext": { "runAsUser": 0 },
                    "containers": [{ "name": "a", "securityContext": { "runAsUser": 0 } }],
                }),
                options(),
            )?,
            json!([
                { "field": "securityContext.runAsUser", "value": "0" },
                { "container": "a", "field": "securityContext.runAsUser", "value": "0" },
            ])
        );
        Ok(())
    }

    #[test]
    fn exempts_a_pod_in_its_own_user_namespace_from_1_36_whose_root_is_no_root_on_the_node(
    ) -> Result<(), String> {
        let root_in_its_namespace = one_container(
            json!({ "securityContext": { "runAsUser": 0 } }),
            own_user_namespace(),
        );

        assert_eq!(
            check(CONTROL, &root_in_its_namespace, options().version(V1_36))?,
            json!([])
        );
        assert_eq!(
            count(CONTROL, &root_in_its_namespace, options().version(V1_35))?,
            1
        );
        Ok(())
    }
}

mod seccomp_restricted {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::SeccompRestricted;

    #[test]
    fn passes_a_profile_on_the_pod_or_on_every_container() -> Result<(), String> {
        assert_eq!(check(CONTROL, &hardened(), options())?, json!([]));
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [
                        {
                            "name": "a",
                            "securityContext": { "seccompProfile": { "type": "RuntimeDefault" } },
                        },
                        {
                            "name": "b",
                            "securityContext": {
                                "seccompProfile": { "type": "Localhost", "localhostProfile": "p.json" },
                            },
                        },
                    ],
                }),
                options(),
            )?,
            json!([])
        );
        Ok(())
    }

    #[test]
    fn fails_a_pod_that_sets_none_by_each_container_that_has_none() -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [
                        {
                            "name": "a",
                            "securityContext": { "seccompProfile": { "type": "RuntimeDefault" } },
                        },
                        { "name": "b" },
                    ],
                }),
                options(),
            )?,
            json!([
                {
                    "container": "b",
                    "field": "securityContext.seccompProfile.type",
                    "isNotSet": true,
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn fails_unconfined_on_a_container_even_when_the_pod_sets_runtime_default() -> Result<(), String>
    {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "securityContext": { "seccompProfile": { "type": "RuntimeDefault" } },
                    "containers": [
                        {
                            "name": "a",
                            "securityContext": { "seccompProfile": { "type": "Unconfined" } },
                        },
                    ],
                }),
                options(),
            )?,
            json!([
                {
                    "container": "a",
                    "field": "securityContext.seccompProfile.type",
                    "value": "Unconfined",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn exempts_a_windows_pod_from_1_25() -> Result<(), String> {
        assert_eq!(
            check(CONTROL, &one_container(empty(), windows()), options())?,
            json!([])
        );
        Ok(())
    }
}

mod capabilities_restricted {
    use super::*;

    const CONTROL: PodSecurityControl = PodSecurityControl::CapabilitiesRestricted;

    #[test]
    fn passes_containers_that_drop_all_and_add_back_only_net_bind_service() -> Result<(), String> {
        assert_eq!(check(CONTROL, &hardened(), options())?, json!([]));
        Ok(())
    }

    #[test]
    fn fails_a_container_that_drops_less_than_all_one_that_drops_nothing_and_one_that_adds_more(
    ) -> Result<(), String> {
        assert_eq!(
            check(
                CONTROL,
                &json!({
                    "containers": [
                        { "name": "a", "securityContext": { "capabilities": { "drop": ["NET_RAW"] } } },
                        { "name": "b" },
                        {
                            "name": "c",
                            "securityContext": {
                                "capabilities": {
                                    "drop": ["ALL"],
                                    "add": ["NET_BIND_SERVICE", "NET_ADMIN"],
                                },
                            },
                        },
                    ],
                }),
                options(),
            )?,
            json!([
                {
                    "container": "a",
                    "field": "securityContext.capabilities.drop",
                    "value": "NET_RAW",
                },
                {
                    "container": "b",
                    "field": "securityContext.capabilities.drop",
                    "isNotSet": true,
                },
                {
                    "container": "c",
                    "field": "securityContext.capabilities.add",
                    "value": "NET_ADMIN",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn exempts_a_windows_pod_from_1_25() -> Result<(), String> {
        assert_eq!(
            check(CONTROL, &one_container(empty(), windows()), options())?,
            json!([])
        );
        Ok(())
    }
}

mod whole_pods_as_clusters_run_them {
    use super::*;

    fn violated(
        spec: &Value,
        level: PodSecurityLevel,
        version: KubernetesVersion,
    ) -> Result<Vec<PodSecurityControl>, String> {
        Ok(
            evaluate_pod_security(&read(spec)?, &PodSecurityOptions { level, version })
                .into_iter()
                .map(|violation| violation.control)
                .collect(),
        )
    }

    #[test]
    fn kube_proxy_fails_baseline_by_its_host_network_privilege_and_host_paths() -> Result<(), String>
    {
        let kube_proxy = json!({
            "hostNetwork": true,
            "containers": [
                {
                    "name": "kube-proxy",
                    "ports": [{ "containerPort": 10249, "hostPort": 10249 }],
                    "securityContext": { "privileged": true },
                },
            ],
            "volumes": [
                { "name": "kube-proxy", "configMap": { "name": "kube-proxy" } },
                { "name": "lib-modules", "hostPath": { "path": "/lib/modules" } },
            ],
        });

        assert_eq!(
            violated(&kube_proxy, BASELINE, V1_37)?,
            vec![
                PodSecurityControl::HostNamespaces,
                PodSecurityControl::PrivilegedContainers,
                PodSecurityControl::HostPathVolumes,
                PodSecurityControl::HostPorts,
            ]
        );
        Ok(())
    }

    #[test]
    fn an_nginx_deployment_with_no_security_context_meets_baseline_and_fails_restricteds_container_controls(
    ) -> Result<(), String> {
        let nginx = json!({
            "containers": [
                { "name": "nginx", "image": "nginx:1.27", "ports": [{ "containerPort": 80 }] },
            ],
        });

        assert!(meets_pod_security_level(
            &read(&nginx)?,
            &PodSecurityOptions {
                level: BASELINE,
                version: V1_37,
            },
        ));
        assert_eq!(
            violated(&nginx, RESTRICTED, V1_37)?,
            vec![
                PodSecurityControl::PrivilegeEscalation,
                PodSecurityControl::RunningAsNonRoot,
                PodSecurityControl::SeccompRestricted,
                PodSecurityControl::CapabilitiesRestricted,
            ]
        );
        Ok(())
    }

    #[test]
    fn a_windows_pod_with_no_security_context_fails_restricted_only_by_running_as_non_root(
    ) -> Result<(), String> {
        assert_eq!(
            violated(
                &json!({ "os": { "name": "windows" }, "containers": [{ "name": "iis" }] }),
                RESTRICTED,
                V1_37,
            )?,
            vec![PodSecurityControl::RunningAsNonRoot]
        );
        Ok(())
    }
}

/// Not one of Node's cases: the order AppArmor goes through a stored block's annotations
/// in, as Node's own module reports it for this block read back from Postgres' jsonb.
mod the_stored_annotations_in_the_order_node_read_them {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn array_indices_first_by_their_number_then_the_order_jsonb_keeps() -> Result<(), String> {
        let mut pod = PodSecurity::new(Vec::new(), Vec::new());
        pod.app_armor_annotations = Some(
            [
                ("sidecar", "unconfined"),
                ("4294967295", "unconfined"),
                ("app", "localhost/x"),
                ("10", "unconfined"),
                ("0x", "unconfined"),
                ("01", "unconfined"),
                ("9", "unconfined"),
            ]
            .into_iter()
            .map(|(container, profile)| (container.to_string(), profile.to_string()))
            .collect::<BTreeMap<String, String>>(),
        );
        let fields: Vec<String> = check_pod_security_control(
            PodSecurityControl::AppArmor,
            &pod,
            &PodSecurityOptions {
                level: BASELINE,
                version: V1_37,
            },
        )
        .into_iter()
        .map(|detail| detail.field)
        .collect();

        let annotation = |container: &str| {
            format!("metadata.annotations[\"{APPARMOR_ANNOTATION_PREFIX}{container}\"]")
        };
        assert_eq!(
            fields,
            ["9", "10", "01", "0x", "sidecar", "4294967295"]
                .into_iter()
                .map(annotation)
                .collect::<Vec<_>>()
        );
        Ok(())
    }
}

/// Not one of Node's cases: a port is said as JavaScript's `String(number)` says it, as
/// Node's own module says this block's (`String(2 ** 60)`).
mod the_host_ports_as_javascript_writes_them {
    use super::*;
    use crate::pod_security::PodSecurityContainer;

    #[test]
    fn a_port_beyond_the_safe_integers_reads_as_its_shortest_number() -> Result<(), String> {
        let mut container = PodSecurityContainer::new("app", PodSecurityContainerList::Containers);
        container.host_ports = Some(vec![80, 1 << 60]);
        let pod = PodSecurity::new(vec![container], Vec::new());

        assert_eq!(
            to_json(&check_pod_security_control(
                PodSecurityControl::HostPorts,
                &pod,
                &PodSecurityOptions {
                    level: BASELINE,
                    version: V1_37,
                },
            ))?,
            json!([{
                "container": "app",
                "field": "ports[*].hostPort",
                "value": "80, 1152921504606847000",
            }])
        );
        Ok(())
    }
}
