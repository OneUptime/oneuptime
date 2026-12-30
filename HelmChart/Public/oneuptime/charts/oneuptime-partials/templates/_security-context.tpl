{{- /*
Pod Security for every pod the chart runs.

HARDENED BY DEFAULT (#17125). Without platform.preset, each container the
chart renders may do what it needs, and little more
(oneuptime.securityContext.defaults): no privilege escalation, the
RuntimeDefault seccomp profile, and

  what runs OneUptime's code, nginx, PgBouncer, a Valkey that keeps nothing
  on disk, and the kubectl Jobs
              the user of its image, never root, and no capability. The
              services, nginx, PgBouncer and the migrate Job have a read-only
              root file system too.
  PostgreSQL, ClickHouse, ClamAV, a Valkey with a volume
              no user: their images start as root to give the volume to a user
              of their own and then switch to it, so an install keeps the
              owner its files have. They lose the capabilities no such start
              uses.
  the global Runner
              its image's user, and of the capabilities the three with which
              its sandbox launcher, installed setuid root, gives each step a
              user of its own. It may escalate for the same reason.
  vLLM        no privilege escalation, and nothing more: its image runs as
              root, and what a GPU's libraries ask of the kernel differs by
              vendor.

These are the containers' own fields and not the pod's, so a sidecar that a
service mesh or an agent adds to a pod keeps the rights it had. They only take
rights away: no capability is added, so a cluster that took the pods before
takes them still. What the values set wins (oneuptime.securityContext.defaults
says how), platform.preset: none turns the defaults off, and on OpenShift,
whose SCC gives each pod its user and its seccomp profile, there are none.

PLATFORM.PRESET (#12859). A namespace that enforces Pod Security "restricted"
refuses a pod unless it runs as a user other than root, with a seccomp
profile, no privilege escalation and every capability dropped: without a
preset, the datastores that start as root and the global Runner. "baseline",
the level many platforms apply by default, takes every pod of the defaults
above (#16332). OpenShift's default SCC, restricted-v2, also refuses a fixed
user ID outside the namespace's range, and assigns one itself. platform.preset
gives every pod the chart renders those fields, the datastores too: the
services, the init containers, the hook Jobs, the CronJobs and the `helm test`
pod.

  restricted     Pod Security restricted. Each pod runs as the user its
                 image's own processes run as (oneuptime.securityContext.users),
                 so a volume keeps working with the files it already has.
  gke-autopilot  The same, which GKE Autopilot accepts.
  openshift      The same without a user, group or fsGroup: OpenShift's
                 restricted-v2 SCC assigns them from the namespace's range.

The probe pings over unprivileged ICMP sockets, which the sysctls of its pod open
to it (oneuptime.securityContext.probeSysctls), with a preset and without. Where
ICMP still fails, the Admin Dashboard's ProbeIcmpUnavailable finding says so.

Each pod spec takes its securityContext from one include of
oneuptime.securityContext.pod, and each container from one of
oneuptime.securityContext.container:

  {{`{{- include "oneuptime.securityContext.pod" (dict "Values" $.Values "Capabilities" $.Capabilities "Own" $.Values.app.podSecurityContext "User" "node" "Indent" 6) }}`}}
  {{`{{- include "oneuptime.securityContext.container" (dict "Values" $.Values "Capabilities" $.Capabilities "Own" $.Values.app.containerSecurityContext "Pod" $.Values.app.podSecurityContext "User" "node" "ReadOnly" true "Indent" 10) }}`}}

  Own      the workload's own context, such as app.podSecurityContext. Empty,
           the chart-wide podSecurityContext or containerSecurityContext is
           its context, unless Inherit is false (ClamAV's and vLLM's never
           inherit it).
  Pod      for a container, its pod's Own.
  User     whose image it is, and so whose user and group it runs as: a key of
           oneuptime.securityContext.users.
  Root     true for a container whose image starts as root, gives the volume
           to its own user and switches to it.
  Image    the image reference, for an image whose variants run as
           different users (PostgreSQL's Alpine image as 70, its Debian one
           as 999).
  ReadOnly true where the container runs on a read-only root file system: it
           writes to its volumes alone, and has one at /tmp
           (oneuptime.scratch.entries, or a volume of the workload's). Given
           Image too, not for an image from before release 19
           (oneuptime.imageRunsNodeJs).
  Indent   the column `securityContext:` starts at. The block starts on a
           line of its own, and nothing is rendered when there is no context.

Under a preset, its fields come first and what is set is laid over them key by
key, so a value of yours always wins (a false or a 0 too, and a map such as
seccompProfile whole), except that capabilities' add and drop are each kept
apart. The probe's pod has its sysctls with a preset and without, unless its
context names sysctls.
*/}}

{{- /* platform.preset: restricted, openshift or gke-autopilot, and "" for "" and none. */}}
{{- define "oneuptime.platformPreset" -}}
{{- $preset := toString ((((.Values).platform) | default dict).preset | default "") -}}
{{- if ne $preset "none" -}}{{- $preset -}}{{- end -}}
{{- end -}}

{{- /*
"true" while the containers get the chart's defaults: without a preset, and not
on OpenShift. Its SCCs give each pod its user, its seccomp profile and its
capabilities; one granted for images that start as root (anyuid) takes no pod
that names a seccomp profile, which would then run under restricted-v2, as a
user that cannot read its volume.
*/}}
{{- define "oneuptime.securityContext.byDefault" -}}
{{- $preset := toString ((((.Values).platform) | default dict).preset | default "") -}}
{{- if and (not $preset) (not (.Capabilities.APIVersions.Has "security.openshift.io/v1")) -}}true{{- end -}}
{{- end -}}

{{- /*
The user and group each image's processes run as, from the image itself:

  node        OneUptime's Rust App (rust/Dockerfile.app), SIP Voice Gateway
              (rust/Dockerfile.sip-voice-gateway), test and test-server
              images, which keep the uid and gid their Node.js images ran as,
              1000, the Home image (USER node), and the E2E image, which
              starts as root and has the same node user.
  runner      the global Runner (rust/Dockerfile.runner), as 1000 too.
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
node:
  runAsUser: 1000
  runAsGroup: 1000
  fsGroup: 1000
runner:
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

{{- /*
"true" for an image of a OneUptime release before 19, by its tag, and nothing
for any other, or for a tag that names no release. OneUptime's services and
probe ran on Node.js then: the probe's image started as root, and the images
wrote to folders of their own. An install that keeps one of them
(image.overrides.probe) keeps the rights it needs.
*/}}
{{- define "oneuptime.imageRunsNodeJs" -}}
{{- $release := include "oneuptime.imageReleaseVersion" (toString .) -}}
{{- if and $release (semverCompare "<19.0.0-0" $release) -}}true{{- end -}}
{{- end -}}

{{- /*
What a container gets without platform.preset, under what the values set: its
own context (Container) and its pod's (Pod). The values win, so that a pod
somebody set up keeps working:

  - A user set for the container or its pod is the only one, with the group it
    has: the image's are left out. runAsUser: null leaves the user to the
    image.
  - A container that is told to run as root (runAsUser: 0, or runAsNonRoot:
    false) keeps its capabilities, and its root file system.
  - capabilities set for the container are the only ones.
  - A privileged container, or one given SYS_ADMIN, may escalate: Kubernetes
    refuses it otherwise.
  - A key set for the pod is not set again for the container.
*/}}
{{- define "oneuptime.securityContext.defaults" -}}
{{- $container := .Container | default dict -}}
{{- $pod := .Pod | default dict -}}
{{- $defaults := dict "allowPrivilegeEscalation" false -}}
{{- if .User -}}
{{- $_ := set $defaults "seccompProfile" (dict "type" "RuntimeDefault") -}}
{{- end -}}
{{- if .Root -}}
{{- /* Kept: CHOWN, DAC_OVERRIDE, FOWNER and FSETID for the volume's owner, SETUID and SETGID to switch to it, KILL to stop what runs as it. */ -}}
{{- $_ := set $defaults "capabilities" (dict "drop" (list "AUDIT_WRITE" "MKNOD" "NET_BIND_SERVICE" "NET_RAW" "SETFCAP" "SETPCAP" "SYS_CHROOT")) -}}
{{- else if .User -}}
{{- $_ := set $defaults "capabilities" (dict "drop" (list "ALL")) -}}
{{- if and .ReadOnly (not (include "oneuptime.imageRunsNodeJs" .Image)) -}}
{{- $_ := set $defaults "readOnlyRootFilesystem" true -}}
{{- end -}}
{{- /* A kubectl image of your own keeps its user: kubectl writes to that user's home. */ -}}
{{- if not (and (eq .User "kubectl") (include "oneuptime.imageReplaced" (dict "Values" .Values "Key" "kubectl"))) -}}
{{- $image := get (include "oneuptime.securityContext.users" . | fromYaml) .User -}}
{{- $_ := set $defaults "runAsNonRoot" true -}}
{{- $_ := set $defaults "runAsUser" $image.runAsUser -}}
{{- $_ := set $defaults "runAsGroup" $image.runAsGroup -}}
{{- end -}}
{{- if eq .User "runner" -}}
{{- /* Kept: SETUID and SETGID, with which the launcher gives a step a user of its own, and KILL, with which it ends one. */ -}}
{{- $_ := set $defaults "capabilities" (dict "drop" (list "AUDIT_WRITE" "CHOWN" "DAC_OVERRIDE" "FOWNER" "FSETID" "MKNOD" "NET_BIND_SERVICE" "NET_RAW" "SETFCAP" "SETPCAP" "SYS_CHROOT")) -}}
{{- $defaults = omit $defaults "allowPrivilegeEscalation" -}}
{{- end -}}
{{- end -}}
{{- $runAs := dict -}}
{{- range $context := list $pod $container -}}
{{- range $key := list "runAsUser" "runAsGroup" "runAsNonRoot" -}}
{{- if hasKey $context $key -}}
{{- $_ := set $runAs $key (get $context $key) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if hasKey $runAs "runAsUser" -}}
{{- $defaults = omit $defaults "runAsUser" "runAsGroup" -}}
{{- if kindIs "invalid" $runAs.runAsUser -}}
{{- $defaults = omit $defaults "runAsNonRoot" -}}
{{- end -}}
{{- else if hasKey $runAs "runAsGroup" -}}
{{- $defaults = omit $defaults "runAsGroup" -}}
{{- end -}}
{{- if or (eq (toString $runAs.runAsUser) "0") (eq (toString $runAs.runAsNonRoot) "false") -}}
{{- $defaults = omit $defaults "runAsNonRoot" "runAsUser" "runAsGroup" "capabilities" "readOnlyRootFilesystem" -}}
{{- end -}}
{{- if hasKey $container "capabilities" -}}
{{- $defaults = omit $defaults "capabilities" -}}
{{- end -}}
{{- $added := list -}}
{{- range ((($container).capabilities).add | default list) -}}
{{- $added = append $added (trimPrefix "CAP_" (toString .)) -}}
{{- end -}}
{{- if or (eq (toString $container.privileged) "true") (has "SYS_ADMIN" $added) -}}
{{- $defaults = omit $defaults "allowPrivilegeEscalation" "capabilities" -}}
{{- end -}}
{{- range $key := list "runAsNonRoot" "seccompProfile" -}}
{{- if hasKey $pod $key -}}
{{- $defaults = omit $defaults $key -}}
{{- end -}}
{{- end -}}
{{- toYaml $defaults -}}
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
{{- /* nginx's image starts as root. As nginx, it reads the certificate's key, which its Secret's volume keeps from others, through the group. */ -}}
{{- if eq (toString .User) "nginx" -}}
{{- if include "oneuptime.securityContext.byDefault" . -}}
{{- $_ := set $base "fsGroup" (int64 (get (include "oneuptime.securityContext.users" . | fromYaml) "nginx").fsGroup) -}}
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
{{- $pod := .Pod -}}
{{- if ne (toString .Inherit) "false" -}}
{{- $context = $context | default .Values.containerSecurityContext -}}
{{- $pod = $pod | default .Values.podSecurityContext -}}
{{- end -}}
{{- $base := dict -}}
{{- if include "oneuptime.platformPreset" . -}}
{{- $base = include "oneuptime.securityContext.presetContainer" . | fromYaml -}}
{{- if and .ReadOnly (not (include "oneuptime.imageRunsNodeJs" .Image)) -}}
{{- $_ := set $base "readOnlyRootFilesystem" true -}}
{{- end -}}
{{- else if include "oneuptime.securityContext.byDefault" . -}}
{{- $base = include "oneuptime.securityContext.defaults" (merge (dict "Container" $context "Pod" $pod) .) | fromYaml -}}
{{- end -}}
{{- if $base -}}
{{- $context = include "oneuptime.securityContext.merge" (dict "Base" $base "Over" $context) | fromYaml -}}
{{- end -}}
{{- include "oneuptime.platformPreset.validateCapabilities" (dict "Values" .Values "Context" $context) -}}
{{- include "oneuptime.securityContext.block" (dict "Context" $context "Indent" .Indent) -}}
{{- end -}}

{{- /*
The probe's container's context, as YAML: probeContainerSecurityContext, or the
preset's in its place, with the chart-wide containerSecurityContext and the
probe's own laid over it, on what every container gets. Root is the chart's
root context, Probe the probe's values.
*/}}
{{- define "oneuptime.probe.containerSecurityContext" -}}
{{- $values := .Root.Values -}}
{{- $probe := .Probe -}}
{{- $context := deepCopy ($values.probeContainerSecurityContext | default dict) -}}
{{- if include "oneuptime.platformPreset" .Root -}}
{{- $context = include "oneuptime.securityContext.presetContainer" . | fromYaml -}}
{{- end -}}
{{- /* An image from before release 19 starts as root, changes users with five more, and its ping does not start without NET_RAW. */ -}}
{{- $runsNodeJs := include "oneuptime.imageRunsNodeJs" (include "oneuptime.image" (dict "Values" $values "ServiceName" "probe")) -}}
{{- if and $runsNodeJs (eq (join " " ((($context.capabilities) | default dict).add | default list)) "NET_BIND_SERVICE") -}}
{{- $_ := set $context.capabilities "add" (list "CHOWN" "DAC_OVERRIDE" "KILL" "NET_BIND_SERVICE" "NET_RAW" "SETGID" "SETUID") -}}
{{- end -}}
{{- range $over := list $values.containerSecurityContext $probe.containerSecurityContext -}}
{{- $context = include "oneuptime.securityContext.merge" (dict "Base" $context "Over" $over) | fromYaml -}}
{{- end -}}
{{- /* As its image's user, on a read-only root file system. */ -}}
{{- if not $runsNodeJs -}}
{{- $context = (include "oneuptime.securityContext.container" (dict "Values" $values "Capabilities" .Root.Capabilities "Own" $context "Pod" $probe.podSecurityContext "User" "probe" "ReadOnly" true "Indent" 0) | fromYaml).securityContext -}}
{{- end -}}
{{- toYaml $context -}}
{{- end -}}

{{- /*
Whether a pod that asks the Kubernetes API nothing gets its service account's
token (#17125): it does not, so code that gets into one finds none there.
A sidecar of a service mesh may read it (automountServiceAccountToken puts it
back in every such pod), and a service account that the values name
(serviceAccount) was given to the pods for something, so theirs stays as that
account has it: Account is its name. platform.preset: none leaves it as
Kubernetes has it.

  {{`{{- with include "oneuptime.serviceAccountToken" (dict "Values" $.Values) }}`}}
  {{`{{- . | nindent 6 }}`}}
  {{`{{- end }}`}}

The probes have a value of their own (probes.<key>.automountServiceAccountToken),
and the global Runner, which runs people's scripts, never has a token.
*/}}
{{- define "oneuptime.serviceAccountToken" -}}
{{- if not (kindIs "invalid" .Values.automountServiceAccountToken) -}}
automountServiceAccountToken: {{ .Values.automountServiceAccountToken }}
{{- else if and (not .Account) (ne (toString (((.Values.platform) | default dict).preset)) "none") -}}
automountServiceAccountToken: false
{{- end -}}
{{- end -}}

{{- /*
/tmp for a container with a read-only root file system (ReadOnly, above): the
volume or volumeMount, by Kind, as a YAML list of one, which the merge helpers
(oneuptime.mergeExtraVolumes and oneuptime.mergeExtraVolumeMounts) put before
the values' own for the services that pass "Scratch". OneUptime keeps the log
of the telemetry it accepted there (without telemetryWal.volume), the files it
has no object storage for, and a backup under way. It is on the node's disk,
as the container's own file system was, and lives as long as the pod. A volume
the values mount at /tmp themselves wins.
*/}}
{{- define "oneuptime.scratch.entries" -}}
{{- if .Scratch -}}
{{- $entry := dict "name" "oneuptime-tmp" "emptyDir" (dict) -}}
{{- $keyField := "name" -}}
{{- if eq .Kind "volumeMount" -}}
{{- $entry = dict "name" "oneuptime-tmp" "mountPath" "/tmp" -}}
{{- $keyField = "mountPath" -}}
{{- end -}}
{{- $taken := false -}}
{{- range (concat (.Global | default list) (.Service | default list)) -}}
{{- if and (kindIs "map" .) (eq (trimSuffix "/" (toString (get . $keyField))) (get $entry $keyField)) -}}
{{- $taken = true -}}
{{- end -}}
{{- end -}}
{{- if not $taken -}}
{{- toYaml (list $entry) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- /*
Pod Security restricted takes no added capability but NET_BIND_SERVICE, and what
the values add is laid over the preset's own context: Kubernetes would make no
pod of it, and say so in an event alone. So a container (Context) with another
one is refused while rendering, with the value that adds it (#16332). Not under
openshift, where an SCC of your own may allow it, nor under gke-autopilot, which
refuses it itself as the chart is installed.
*/}}
{{- define "oneuptime.platformPreset.validateCapabilities" -}}
{{- if eq (include "oneuptime.platformPreset" .) "restricted" -}}
{{- with without ((((.Context).capabilities) | default dict).add | default list) "NET_BIND_SERVICE" -}}
{{- $paths := include "oneuptime.securityContext.pathsAdding" (dict "Under" $.Values "Path" list "Capabilities" .) | trim | splitList "\n" -}}
{{- fail (printf "%s %s %s, and platform.preset=restricted runs every pod under Pod Security restricted, which takes no added capability but NET_BIND_SERVICE: Kubernetes would create no pod with it. Take it out of capabilities.add. If the namespace takes such a pod, leave platform.preset empty: every container then gets no more than it needs, and what you add is kept." (join " and " $paths) (ternary "adds" "add" (eq (len $paths) 1)) (join ", " .)) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- /* The values that add one of Capabilities to a container, by path (nginx.containerSecurityContext), a line each. */}}
{{- define "oneuptime.securityContext.pathsAdding" -}}
{{- $capabilities := .Capabilities -}}
{{- $path := .Path -}}
{{- range $key, $value := .Under -}}
{{- if kindIs "map" $value -}}
{{- $here := append $path $key -}}
{{- if eq $key "containerSecurityContext" -}}
{{- $found := false -}}
{{- range ((($value.capabilities) | default dict).add | default list) -}}
{{- if has . $capabilities -}}
{{- $found = true -}}
{{- end -}}
{{- end -}}
{{- if $found }}
{{ join "." $here }}
{{- end -}}
{{- else -}}
{{- include "oneuptime.securityContext.pathsAdding" (dict "Under" $value "Path" $here "Capabilities" $capabilities) -}}
{{- end -}}
{{- end -}}
{{- end -}}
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
{{- $raw := list -}}
{{- range $key, $probe := .Values.probes -}}
{{- if or (not (hasKey $probe "enabled")) $probe.enabled -}}
{{- $context := include "oneuptime.probe.containerSecurityContext" (dict "Root" $ "Probe" $probe) | fromYaml -}}
{{- if has "NET_RAW" ((($context.capabilities) | default dict).add | default list) -}}
{{- $raw = append $raw (printf "%s-probe-%s" $.Release.Name $key) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if eq $level "restricted" }}

WARNING: namespace {{ .Release.Namespace }} enforces Pod Security restricted, which refuses a pod unless it runs as a user other than root, with a seccomp profile, no privilege escalation and every capability dropped. {{ if include "oneuptime.securityContext.byDefault" . }}Without a preset in platform.preset the datastores' pods start as root and the global Runner's switches users, so Kubernetes creates none of these{{ else }}Without a preset in platform.preset the pods this chart runs set none of that, so Kubernetes creates none of them{{ end }}: the only trace is a FailedCreate event on each ReplicaSet and StatefulSet. Set platform.preset: {{ $preset }} and run helm upgrade again.
{{- else if and (eq $level "baseline") $raw }}

WARNING: namespace {{ .Release.Namespace }} enforces Pod Security baseline, which refuses the NET_RAW capability that {{ join ", " $raw }} has in these values, so Kubernetes creates none of its pods and none of its monitors is checked. The probe pings without it: take NET_RAW out of capabilities.add, or a probe image from before release 19 out of image.overrides, and run helm upgrade again.
{{- else if $openshift }}

Note: this is an OpenShift cluster. Its default SCC, restricted-v2, runs each pod as a user and a group it picks from the namespace's range: it refuses the group the probe's pod names, so no probe pod starts, and the datastores' images expect a user of their own. Set platform.preset: openshift and run helm upgrade again; docs/configuration.md says, under "Pod Security", what each pod then runs as.
{{- end -}}
{{- end -}}
{{- end -}}
