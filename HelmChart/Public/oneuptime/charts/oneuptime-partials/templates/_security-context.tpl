{{- /*
Pod Security for every pod the chart runs (platform.preset, #12859).

A namespace that enforces Pod Security "restricted" refuses a pod unless it
runs as a user other than root, with a seccomp profile, no privilege
escalation and every capability dropped. "baseline", the level many platforms
apply by default, refuses the NET_RAW capability the probe adds for ping and
traceroute. OpenShift's default SCC, restricted-v2, also refuses a fixed user
ID outside the namespace's range, and assigns one itself. platform.preset
gives every pod the chart renders those fields: the services, the datastores,
the init containers, the hook Jobs, the CronJobs and the `helm test` pod.

  restricted     Pod Security restricted. Each pod runs as the user its
                 image's own processes run as (oneuptime.securityContext.users),
                 so a volume keeps working with the files it already has.
  gke-autopilot  The same, which GKE Autopilot accepts.
  openshift      The same without a user, group or fsGroup: OpenShift's
                 restricted-v2 SCC assigns them from the namespace's range.

The probe then has none of the capabilities probeContainerSecurityContext adds:
it pings over unprivileged ICMP sockets, which the sysctls of its pod open to
it (oneuptime.securityContext.probeSysctls), and it cannot capture packets.
Where ICMP still fails, the Admin Dashboard's ProbeIcmpUnavailable finding says
so.

Each pod spec takes its securityContext from one include of
oneuptime.securityContext.pod, and each container from one of
oneuptime.securityContext.container:

  {{`{{- include "oneuptime.securityContext.pod" (dict "Values" $.Values "Own" $.Values.app.podSecurityContext "User" "node" "Indent" 6) }}`}}
  {{`{{- include "oneuptime.securityContext.container" (dict "Values" $.Values "Own" $.Values.app.containerSecurityContext "Indent" 10) }}`}}

  Own      the workload's own context, such as app.podSecurityContext. Set,
           it is used whole, as before; empty, the chart-wide
           podSecurityContext or containerSecurityContext is, unless Inherit
           is false (ClamAV's and vLLM's never inherit it).
  User     whose user and group the pod runs as under restricted and
           gke-autopilot: a key of oneuptime.securityContext.users.
  Image    the image reference, for an image whose variants run as
           different users (PostgreSQL's Alpine image as 70, its Debian one
           as 999).
  Indent   the column `securityContext:` starts at. The block starts on a
           line of its own, and nothing is rendered when there is no context.

Without a preset each renders what the chart rendered before: Own, or the
chart-wide context, or nothing; the probe's pod has its sysctls all the same,
unless its context names sysctls. With one, the preset's fields come first and
what is set is laid over them key by key, so a value of yours always wins (a
false or a 0 too, and a map such as seccompProfile whole), except that
capabilities' add and drop are each kept apart.
*/}}

{{- /* platform.preset: "", restricted, openshift or gke-autopilot. */}}
{{- define "oneuptime.platformPreset" -}}
{{- toString ((((.Values).platform) | default dict).preset | default "") -}}
{{- end -}}

{{- /*
The user and group each image's processes run as, from the image itself:

  nonroot     OneUptime's Rust Home (rust/Dockerfile.oneuptime-home) image:
              numeric nonroot user, 65532.
  node        OneUptime's Rust App (rust/Dockerfile.app), Runner
              (rust/Dockerfile.runner) and SIP Voice Gateway
              (rust/Dockerfile.sip-voice-gateway), which keep the uid and gid
              their Node.js images ran as, 1000, the test and test-server
              images (USER node), and the E2E image, which starts as root and
              has the same node user.
  probe       the Rust Probe (rust/Dockerfile.probe), as 65532.
  kubectl     the image the chart's kubectl Jobs run (_kubectl.tpl): the
              Rust Runner's, as 1000.
  nginx       OneUptime's ingress image: nginx, 101.
  postgres    postgres: 999 in the Debian image, 70 in the Alpine one.
  clickhouse  clickhouse/clickhouse-server and clickhouse-keeper: 101.
  valkey      valkey/valkey: 999, in group 1000 in the Alpine image and 999 in
              the Debian one.
  pgbouncer   edoburu/pgbouncer: postgres, 70.
  clamav      clamav/clamav (Alpine): clamav, 100, in group 101.

A datastore's fsGroupChangePolicy is OnRootMismatch, so a restart does not
walk every file of its volume.
*/}}
{{- define "oneuptime.securityContext.users" -}}
{{- $alpine := contains "alpine" (toString .Image) -}}
nonroot:
  runAsUser: 65532
  runAsGroup: 65532
  fsGroup: 65532
node:
  runAsUser: 1000
  runAsGroup: 1000
  fsGroup: 1000
probe:
  runAsUser: 65532
  runAsGroup: 65532
  fsGroup: 65532
kubectl:
  runAsUser: 1000
  runAsGroup: 1000
  fsGroup: 1000
nginx:
  runAsUser: 101
  runAsGroup: 101
  fsGroup: 101
postgres:
  runAsUser: {{ ternary 70 999 $alpine }}
  runAsGroup: {{ ternary 70 999 $alpine }}
  fsGroup: {{ ternary 70 999 $alpine }}
  fsGroupChangePolicy: OnRootMismatch
clickhouse:
  runAsUser: 101
  runAsGroup: 101
  fsGroup: 101
  fsGroupChangePolicy: OnRootMismatch
valkey:
  runAsUser: 999
  runAsGroup: {{ ternary 1000 999 $alpine }}
  fsGroup: {{ ternary 1000 999 $alpine }}
  fsGroupChangePolicy: OnRootMismatch
pgbouncer:
  runAsUser: 70
  runAsGroup: 70
  fsGroup: 70
clamav:
  runAsUser: 100
  runAsGroup: 101
  fsGroup: 101
{{- end -}}

{{- /*
Base, with each key of Over laid over it (both maps), as YAML. capabilities
is merged one level down, so Over's add keeps Base's drop.
*/}}
{{- define "oneuptime.securityContext.merge" -}}
{{- $merged := deepCopy (.Base | default dict) -}}
{{- if kindIs "map" .Over -}}
{{- range $key, $value := .Over -}}
{{- $current := get $merged $key -}}
{{- if and (eq $key "capabilities") (kindIs "map" $value) (kindIs "map" $current) -}}
{{- $capabilities := deepCopy $current -}}
{{- range $name, $list := $value -}}
{{- $_ := set $capabilities $name $list -}}
{{- end -}}
{{- $_ := set $merged $key $capabilities -}}
{{- else -}}
{{- $_ := set $merged $key $value -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toYaml $merged -}}
{{- end -}}

{{- /* The `securityContext:` block for a context, at Indent, on a new line; nothing for none. */}}
{{- define "oneuptime.securityContext.block" -}}
{{- if .Context -}}
{{- printf "\n%s" (dict "securityContext" .Context | toYaml | trim | indent (int .Indent)) -}}
{{- end -}}
{{- end -}}

{{- /*
What the probe's pod opens to a user other than root, as Docker does for a
container of its own: pings, and ports below 1024, such as UDP 162 for SNMP
traps. The capabilities for both reach the probe through its image, but not on
a container runtime that gives such a user none. Both sysctls are safe ones,
which every Pod Security level allows, since Kubernetes 1.18 and 1.22. A node
can be two versions older than its cluster, and would refuse the pod.
*/}}
{{- define "oneuptime.securityContext.probeSysctls" -}}
{{- $version := .Capabilities.KubeVersion.Version -}}
{{- if or (include "oneuptime.platformPreset" .) (semverCompare ">=1.20-0" $version) }}
- name: net.ipv4.ping_group_range
  value: "0 2147483647"
{{- end }}
{{- if semverCompare ">=1.24-0" $version }}
- name: net.ipv4.ip_unprivileged_port_start
  value: "0"
{{- end }}
{{- end -}}

{{- define "oneuptime.securityContext.pod" -}}
{{- $context := .Own -}}
{{- if and (not $context) (ne (toString .Inherit) "false") -}}
{{- $context = .Values.podSecurityContext -}}
{{- end -}}
{{- $base := dict -}}
{{- $preset := include "oneuptime.platformPreset" . -}}
{{- if $preset -}}
{{- $base = dict "runAsNonRoot" true "seccompProfile" (dict "type" "RuntimeDefault") -}}
{{- $user := get (include "oneuptime.securityContext.users" . | fromYaml) (toString .User) | default dict -}}
{{- range $key, $value := $user -}}
{{- if or (ne $preset "openshift") (not (has $key (list "runAsUser" "runAsGroup" "fsGroup"))) -}}
{{- $_ := set $base $key $value -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if eq (toString .User) "probe" -}}
{{- with include "oneuptime.securityContext.probeSysctls" . | fromYamlArray -}}
{{- $_ := set $base "sysctls" . -}}
{{- end -}}
{{- /* A file from a Secret that only root may read is open to the probe's
group too. OpenShift gives a pod a group of its own. */ -}}
{{- if ne $preset "openshift" -}}
{{- $_ := set $base "fsGroup" (int64 (get (include "oneuptime.securityContext.users" . | fromYaml) "probe").fsGroup) -}}
{{- end -}}
{{- end -}}
{{- with include "oneuptime.telemetryWal.fsGroup" . -}}
{{- $_ := set $base "fsGroup" (int64 .) -}}
{{- end -}}
{{- if $base -}}
{{- $context = include "oneuptime.securityContext.merge" (dict "Base" $base "Over" $context) | fromYaml -}}
{{- end -}}
{{- include "oneuptime.securityContext.block" (dict "Context" $context "Indent" .Indent) -}}
{{- end -}}

{{- /* What platform.preset gives every container. */}}
{{- define "oneuptime.securityContext.presetContainer" -}}
allowPrivilegeEscalation: false
capabilities:
  drop:
    - ALL
{{- end -}}

{{- define "oneuptime.securityContext.container" -}}
{{- $context := .Own -}}
{{- if and (not $context) (ne (toString .Inherit) "false") -}}
{{- $context = .Values.containerSecurityContext -}}
{{- end -}}
{{- if include "oneuptime.platformPreset" . -}}
{{- $context = include "oneuptime.securityContext.merge" (dict "Base" (include "oneuptime.securityContext.presetContainer" . | fromYaml) "Over" $context) | fromYaml -}}
{{- end -}}
{{- include "oneuptime.securityContext.block" (dict "Context" $context "Indent" .Indent) -}}
{{- end -}}

{{- /*
What a preset cannot give a pod by itself, refused while rendering, with what
to set instead (templates/platform-preset-guard.yaml).
*/}}
{{- define "oneuptime.platformPreset.validate" -}}
{{- $preset := include "oneuptime.platformPreset" . -}}
{{- if $preset -}}
{{- if and (not .Values.deployment.disableDeployments) .Values.nginx.enabled ((.Values.nginx).sysctlTuning).enabled -}}
{{- fail (printf "nginx.sysctlTuning.enabled runs a privileged init container, and platform.preset=%s runs none: Pod Security restricted, OpenShift's restricted-v2 SCC and GKE Autopilot each refuse one. Turn nginx.sysctlTuning off, and set those sysctls on the nodes instead." $preset) -}}
{{- end -}}
{{- if and ((.Values.vllm).enabled) (not (.Values.vllm).podSecurityContext) -}}
{{- fail (printf "vllm.enabled runs the vLLM image, which runs as root, and platform.preset=%s runs every pod as a user other than root. Set vllm.podSecurityContext to the user your vLLM image can run as (runAsUser, runAsGroup and fsGroup; on OpenShift, runAsNonRoot: true lets the SCC assign them), or run vLLM outside this release." $preset) -}}
{{- end -}}
{{- if and (((.Values.cronJobs).e2e).enabled) (not .Values.deployment.disableDeployments) -}}
{{- fail (printf "cronJobs.e2e runs OneUptime's browser tests, as root, and is for development only; platform.preset=%s runs every pod as a user other than root. Turn cronJobs.e2e off." $preset) -}}
{{- end -}}
{{- $altinityOperator := index .Values "altinity-clickhouse-operator" | default dict -}}
{{- if and (eq $preset "restricted") (include "oneuptime.altinity.operatorInstalled" .) -}}
{{- $crdHook := $altinityOperator.crdHook | default dict -}}
{{- $hookNonRoot := or (eq (toString $crdHook.enabled) "false") (eq (toString (($crdHook.containerSecurityContext) | default dict).runAsNonRoot) "true") -}}
{{- if or (ne (toString (($altinityOperator.podSecurityContext) | default dict).runAsNonRoot) "true") (not $hookNonRoot) -}}
{{- fail "platform.preset=restricted runs every pod as a user other than root, and the ClickHouse operator this release installs (highAvailability, clickhouseOperator.altinity.enabled) runs as its image's user, nobody, which Kubernetes cannot check by name, with its own security contexts. Give it the ones docs/configuration.md lists under \"Pod Security\": altinity-clickhouse-operator.podSecurityContext with runAsNonRoot: true and runAsUser: 65534, and the operator's, metrics' and crdHook's containerSecurityContext." -}}
{{- end -}}
{{- end -}}
{{- $cnpgEnabled := ((.Values.postgresOperator).cnpg).enabled -}}
{{- if and (eq $preset "openshift") (ternary .Values.highAvailability $cnpgEnabled (kindIs "invalid" $cnpgEnabled)) -}}
{{- $cnpgUser := (((index .Values "cloudnative-pg") | default dict).containerSecurityContext | default dict).runAsUser -}}
{{- if not (kindIs "invalid" $cnpgUser) -}}
{{- fail (printf "platform.preset=openshift lets OpenShift's restricted-v2 SCC give each pod a user from the namespace's range, and the CloudNativePG operator this release installs (highAvailability, postgresOperator.cnpg.enabled) asks for user %v, which restricted-v2 refuses. Set cloudnative-pg.containerSecurityContext.runAsUser and runAsGroup to null." $cnpgUser) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- /*
NOTES: a namespace that enforces Pod Security baseline or restricted, or an
OpenShift cluster, without platform.preset (tests/platform-preset_test.yaml).
Read against the cluster: helm template says nothing.
*/}}
{{- define "oneuptime.platformPreset.notes" -}}
{{- if and (not (include "oneuptime.platformPreset" .)) (not .Values.deployment.disableDeployments) -}}
{{- $namespace := lookup "v1" "Namespace" "" .Release.Namespace | default dict -}}
{{- $level := get ((($namespace).metadata).labels | default dict) "pod-security.kubernetes.io/enforce" -}}
{{- $openshift := .Capabilities.APIVersions.Has "security.openshift.io/v1" -}}
{{- $preset := ternary "openshift" "restricted" $openshift -}}
{{- $probes := list -}}
{{- range $key, $probe := .Values.probes -}}
{{- if or (not (hasKey $probe "enabled")) $probe.enabled -}}
{{- $probes = append $probes $key -}}
{{- end -}}
{{- end -}}
{{- if eq $level "restricted" }}

WARNING: namespace {{ .Release.Namespace }} enforces Pod Security restricted, which refuses a pod unless it runs as a user other than root, with a seccomp profile, no privilege escalation and every capability dropped. Without platform.preset the pods this chart runs set none of that, and the probe adds the NET_RAW capability for ping, so Kubernetes creates none of them: the only trace is a FailedCreate event on each ReplicaSet and StatefulSet. Set platform.preset: {{ $preset }} and run helm upgrade again.
{{- else if and (eq $level "baseline") $probes }}

WARNING: namespace {{ .Release.Namespace }} enforces Pod Security baseline, which refuses the NET_RAW capability the probe adds for ping and traceroute, so Kubernetes creates no probe pod and no monitor is checked. Set platform.preset: {{ $preset }} and run helm upgrade again: the probe then runs as a user other than root, with no added capability, and pings over unprivileged ICMP sockets.
{{- else if $openshift }}

Note: this is an OpenShift cluster. Its default SCC, restricted-v2, refuses the capabilities the probe adds for ping, NET_RAW among them, so no probe pod starts, and runs the other pods as users it picks from the namespace's range. Set platform.preset: openshift and run helm upgrade again; docs/configuration.md says, under "Pod Security", how to keep the probe's root supervisor with an SCC of its own.
{{- end -}}
{{- end -}}
{{- end -}}
