{{/*
=============================================================================
Which profile `scale: auto` runs, and what the install notes say about the
size an install runs (#12916). The profiles themselves, and the numbers
these read, are in templates/_scale-profiles.tpl.

`scale: auto` chooses small or medium from the cluster's nodes, once, and
keeps the choice. The first render that can see the nodes adds up the CPU
and memory that the nodes OneUptime can run on - Ready, not cordoned, not
of another OS than Linux, which its images are built for, chosen by the
chart-wide nodeSelector and affinity.nodeAffinity's required terms, and with
no NoSchedule or NoExecute taint the chart-wide tolerations do not tolerate
(oneuptime.scale.nodeTakesPods, #13076) - have to allocate, and
takes the largest profile of oneuptime.scale.autoThresholds that they hold,
or small. So a node pool set aside for OneUptime with a taint and a label is
the pool it sizes from. A service's own nodeSelector or affinity plays no
part: the chart-wide ones are where the pods go unless a service says
otherwise, and the docs say so (docs/sizing.md).
templates/scale/auto/configmap.yaml keeps the choice in the ConfigMap
<release>-scale-auto, and every later render runs the profile it names, so
nodes coming and going never resize a running install. Deleting the
ConfigMap has the next upgrade choose again.

lookup sees nothing under `helm template` (Argo CD) or a client-side dry
run: there auto runs small and keeps nothing (chosenFrom stays empty), and
the first render that can see the nodes chooses. Listing nodes takes a
cluster-wide read: where a release may act in its own namespace alone,
Kubernetes refuses it, and helm install fails with "nodes is forbidden", as
it does for global.storageClassCheck's list of StorageClasses.

oneuptime.scale.auto returns, as YAML:
  auto        whether scale is auto
  profile     the profile auto runs
  from        stored (the ConfigMap's choice), nodes (chosen by this
              render), or none (no node seen, so small)
  chosenFrom  the nodes it chose from, in words; empty for none
It settles once a render, in .Values, as oneuptime.highAvailability.auto
does, so every template and NOTES.txt run the same profile. Some templates
ask which profile runs with a context that holds the values alone
(dict "Values" .Values), which cannot look anything up: the deepest
template, templates/scale/auto/configmap.yaml, which Helm renders first,
settles it before any of them asks, and a template that asks first fails
rather than guess (Tests/Ops/HelmScaleAuto.test.js). Tested in
tests/scale-auto_test.yaml.
=============================================================================
*/}}
{{- define "oneuptime.scale.auto" -}}
{{- $raw := trim (toString (default "" (.Values).scale)) | lower -}}
{{- if ne $raw "auto" -}}
auto: false
{{- else -}}
{{- $memo := "oneuptimeScaleAuto" -}}
{{- if not (hasKey .Values $memo) -}}
{{- if not (hasKey . "Release") -}}
{{- fail "scale is auto, and a template asked which profile that is before templates/scale/auto/configmap.yaml settled it: that template has to stay the deepest of the chart's, which Helm renders first." -}}
{{- end -}}
{{- $answer := dict "auto" true "profile" "small" "from" "none" "chosenFrom" "" -}}
{{- $stored := (lookup "v1" "ConfigMap" .Release.Namespace (printf "%s-scale-auto" .Release.Name)) | default dict -}}
{{- $storedProfile := toString (dig "data" "profile" "" $stored) -}}
{{- $storedFrom := toString (dig "data" "chosenFrom" "" $stored) -}}
{{- if and $storedFrom (has $storedProfile (list "small" "medium" "large" "petabyte")) -}}
{{- $_ := set $answer "profile" $storedProfile -}}
{{- $_ := set $answer "from" "stored" -}}
{{- $_ := set $answer "chosenFrom" $storedFrom -}}
{{- else -}}
{{- $nodes := (lookup "v1" "Node" "" "").items | default list -}}
{{- if $nodes -}}
{{- $count := 0 -}}
{{- $cpu := 0 -}}
{{- $memory := 0 -}}
{{- /* The nodes of another OS than the pods' (Windows, on a mixed cluster), which the notes name. */ -}}
{{- $pinnedOs := toString (index (include "oneuptime.nodeSelector" .Values.nodeSelector | fromYaml) "kubernetes.io/os") -}}
{{- $otherOs := 0 -}}
{{- range $node := $nodes -}}
{{- $usable := not (dig "spec" "unschedulable" false $node) -}}
{{- if not (include "oneuptime.scale.nodeTakesPods" (dict "Node" $node "Values" $.Values)) -}}
{{- $usable = false -}}
{{- end -}}
{{- $nodeOs := toString (dig "metadata" "labels" "kubernetes.io/os" "" $node) -}}
{{- if and $nodeOs (ne $nodeOs $pinnedOs) -}}
{{- $otherOs = add1 $otherOs -}}
{{- end -}}
{{- $ready := false -}}
{{- range (dig "status" "conditions" list $node) -}}
{{- if and (eq (toString .type) "Ready") (eq (toString .status) "True") -}}
{{- $ready = true -}}
{{- end -}}
{{- end -}}
{{- if and $usable $ready -}}
{{- $count = add1 $count -}}
{{- $cpu = add $cpu (include "oneuptime.cpuToMillicores" (dig "status" "allocatable" "cpu" "0" $node) | int64) -}}
{{- $memory = add $memory (include "oneuptime.memoryToBytes" (dig "status" "allocatable" "memory" "0" $node) | int64) -}}
{{- end -}}
{{- end -}}
{{- $thresholds := include "oneuptime.scale.autoThresholds" . | fromYaml -}}
{{- $chosen := "small" -}}
{{- range $profile := list "medium" "large" "petabyte" -}}
{{- with (index $thresholds $profile) -}}
{{- if and (ge $cpu (include "oneuptime.cpuToMillicores" .cpu | int64)) (ge $memory (include "oneuptime.memoryToBytes" .memory | int64)) -}}
{{- $chosen = $profile -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $_ := set $answer "profile" $chosen -}}
{{- $_ := set $answer "from" "nodes" -}}
{{- /* The chart-wide values that placed the pods, named where they are set, so the notes say what narrowed the nodes. */ -}}
{{- $placedBy := list -}}
{{- if .Values.nodeSelector -}}
{{- $placedBy = append $placedBy "nodeSelector" -}}
{{- end -}}
{{- if dig "nodeAffinity" "requiredDuringSchedulingIgnoredDuringExecution" "nodeSelectorTerms" list (.Values.affinity | default dict) -}}
{{- $placedBy = append $placedBy "affinity" -}}
{{- end -}}
{{- if .Values.tolerations -}}
{{- $placedBy = append $placedBy "tolerations" -}}
{{- end -}}
{{- $given := "" -}}
{{- if eq (len $placedBy) 1 -}}
{{- $given = first $placedBy -}}
{{- else if $placedBy -}}
{{- $given = printf "%s and %s" (join ", " (initial $placedBy)) (last $placedBy) -}}
{{- end -}}
{{- /* "Linux nodes" where some nodes run another OS, which none of the pods run on. */ -}}
{{- $nodesWord := ternary "node" "nodes" (eq $count 1) -}}
{{- if and $otherOs (eq $pinnedOs "linux") -}}
{{- $nodesWord = printf "Linux %s" $nodesWord -}}
{{- end -}}
{{- if and $count (or $given $otherOs) -}}
{{- $_ := set $answer "chosenFrom" (printf "%d %s of %d that OneUptime can run on%s, with %.1f CPUs and %.1f GiB of memory to allocate" $count $nodesWord (len $nodes) (ternary (printf ", given %s" $given) "" (ne $given "")) (divf $cpu 1000.0) (divf $memory 1073741824.0)) -}}
{{- else if $count -}}
{{- $_ := set $answer "chosenFrom" (printf "%d %s OneUptime can run on, with %.1f CPUs and %.1f GiB of memory to allocate" $count $nodesWord (divf $cpu 1000.0) (divf $memory 1073741824.0)) -}}
{{- else if or $given $otherOs -}}
{{- $why := list "cordoned" "not ready" (ternary "tainted with no matching toleration" "tainted" (has "tolerations" $placedBy)) -}}
{{- $leftOutBy := without $placedBy "tolerations" -}}
{{- if $leftOutBy -}}
{{- $why = append $why (printf "left out by %s" (join " and " $leftOutBy)) -}}
{{- end -}}
{{- if $otherOs -}}
{{- $why = append $why (printf "not %s" (ternary "Linux" $pinnedOs (eq $pinnedOs "linux"))) -}}
{{- end -}}
{{- $_ := set $answer "chosenFrom" (printf "%d %s, none of which OneUptime can run on (%s, or %s)" (len $nodes) (ternary "node" "nodes" (eq (len $nodes) 1)) (join ", " (initial $why)) (last $why)) -}}
{{- else -}}
{{- $_ := set $answer "chosenFrom" (printf "%d %s, none of which OneUptime can run on (cordoned, tainted or not ready)" (len $nodes) (ternary "node" "nodes" (eq (len $nodes) 1))) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $_ := set .Values $memo $answer -}}
{{- end -}}
{{- toYaml (index .Values $memo) -}}
{{- end -}}
{{- end -}}

{{/*
Whether the scheduler would let OneUptime's pods onto a Node, as far as the
chart-wide placement values say (#13076): "true" or empty.
  - nodeSelector: the node has each of its labels, with that value;
  - the OS: every pod pins kubernetes.io/os: linux under nodeSelector
    (oneuptime.nodeSelector), as every image the chart runs is built for
    Linux only, so a node the kubelet labelled with another OS - a Windows
    node of a mixed cluster - takes none of them. The kubelet labels every
    node so; one without the label is counted, as it always was;
  - affinity.nodeAffinity.requiredDuringSchedulingIgnoredDuringExecution:
    the node meets one of its nodeSelectorTerms, each of whose
    matchExpressions (In, NotIn, Exists, DoesNotExist, Gt, Lt on the node's
    labels) and matchFields (metadata.name, In or NotIn) it meets; a term
    with neither meets no node, as the scheduler has it;
  - every NoSchedule or NoExecute taint of the node is tolerated by one of
    tolerations, matched as Kubernetes matches them: the same effect, or
    none; the same key, or none; and Exists, or Equal (the default) with the
    same value.
Readiness and cordoning are oneuptime.scale.auto's to check. Usage:
  include "oneuptime.scale.nodeTakesPods" (dict "Node" $node "Values" .Values)
*/}}
{{- define "oneuptime.scale.nodeTakesPods" -}}
{{- $node := .Node -}}
{{- $name := toString (dig "metadata" "name" "" $node) -}}
{{- $labels := dig "metadata" "labels" dict $node -}}
{{- $fits := true -}}
{{- range $key, $value := (.Values.nodeSelector | default dict) -}}
{{- if or (not (hasKey $labels $key)) (ne (toString (index $labels $key)) (toString $value)) -}}
{{- $fits = false -}}
{{- end -}}
{{- end -}}
{{- $os := toString (index (include "oneuptime.nodeSelector" .Values.nodeSelector | fromYaml) "kubernetes.io/os") -}}
{{- $nodeOs := toString (dig "kubernetes.io/os" "" $labels) -}}
{{- if and $nodeOs (ne $nodeOs $os) -}}
{{- $fits = false -}}
{{- end -}}
{{- $terms := dig "nodeAffinity" "requiredDuringSchedulingIgnoredDuringExecution" "nodeSelectorTerms" list (.Values.affinity | default dict) -}}
{{- if and $fits $terms -}}
{{- $metTerm := false -}}
{{- range $term := $terms -}}
{{- $term = $term | default dict -}}
{{- $expressions := $term.matchExpressions | default list -}}
{{- $fields := $term.matchFields | default list -}}
{{- $meets := not (and (empty $expressions) (empty $fields)) -}}
{{- range $expression := $expressions -}}
{{- $key := toString $expression.key -}}
{{- $operator := toString $expression.operator -}}
{{- $values := list -}}
{{- range ($expression.values | default list) -}}
{{- $values = append $values (toString .) -}}
{{- end -}}
{{- $has := hasKey $labels $key -}}
{{- $label := "" -}}
{{- if $has -}}
{{- $label = toString (index $labels $key) -}}
{{- end -}}
{{- if eq $operator "In" -}}
{{- if not (and $has (has $label $values)) -}}{{- $meets = false -}}{{- end -}}
{{- else if eq $operator "NotIn" -}}
{{- if and $has (has $label $values) -}}{{- $meets = false -}}{{- end -}}
{{- else if eq $operator "Exists" -}}
{{- if not $has -}}{{- $meets = false -}}{{- end -}}
{{- else if eq $operator "DoesNotExist" -}}
{{- if $has -}}{{- $meets = false -}}{{- end -}}
{{- else if has $operator (list "Gt" "Lt") -}}
{{- $bound := toString (first $values | default "") -}}
{{- if not (and $has (regexMatch "^-?[0-9]+$" $label) (regexMatch "^-?[0-9]+$" $bound)) -}}
{{- $meets = false -}}
{{- else if and (eq $operator "Gt") (le (atoi $label) (atoi $bound)) -}}
{{- $meets = false -}}
{{- else if and (eq $operator "Lt") (ge (atoi $label) (atoi $bound)) -}}
{{- $meets = false -}}
{{- end -}}
{{- else -}}
{{- $meets = false -}}
{{- end -}}
{{- end -}}
{{- range $field := $fields -}}
{{- $values := list -}}
{{- range ($field.values | default list) -}}
{{- $values = append $values (toString .) -}}
{{- end -}}
{{- $operator := toString $field.operator -}}
{{- if ne (toString $field.key) "metadata.name" -}}
{{- $meets = false -}}
{{- else if eq $operator "In" -}}
{{- if not (has $name $values) -}}{{- $meets = false -}}{{- end -}}
{{- else if eq $operator "NotIn" -}}
{{- if has $name $values -}}{{- $meets = false -}}{{- end -}}
{{- else -}}
{{- $meets = false -}}
{{- end -}}
{{- end -}}
{{- if $meets -}}
{{- $metTerm = true -}}
{{- end -}}
{{- end -}}
{{- $fits = $metTerm -}}
{{- end -}}
{{- if $fits -}}
{{- range $taint := (dig "spec" "taints" list $node) -}}
{{- if has (toString $taint.effect) (list "NoSchedule" "NoExecute") -}}
{{- $tolerated := false -}}
{{- range $toleration := ($.Values.tolerations | default list) -}}
{{- $toleration = $toleration | default dict -}}
{{- $effect := ternary "" (toString $toleration.effect) (kindIs "invalid" $toleration.effect) -}}
{{- $key := ternary "" (toString $toleration.key) (kindIs "invalid" $toleration.key) -}}
{{- $operator := ternary "" (toString $toleration.operator) (kindIs "invalid" $toleration.operator) -}}
{{- $value := ternary "" (toString $toleration.value) (kindIs "invalid" $toleration.value) -}}
{{- $taintKey := ternary "" (toString $taint.key) (kindIs "invalid" $taint.key) -}}
{{- $taintValue := ternary "" (toString $taint.value) (kindIs "invalid" $taint.value) -}}
{{- if and (or (not $effect) (eq $effect (toString $taint.effect))) (or (not $key) (eq $key $taintKey)) -}}
{{- if or (eq $operator "Exists") (and (has $operator (list "" "Equal")) (eq $value $taintValue)) -}}
{{- $tolerated = true -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if not $tolerated -}}
{{- $fits = false -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if $fits -}}true{{- end -}}
{{- end -}}

{{/*
The telemetry a day, before compression, that a ClickHouse volume of Size
has room for, for as long as projects keep it by default: the sizing pages'
formula with oneuptime.scale.telemetryStorage's numbers, in GB, to one
decimal place. Usage:
  include "oneuptime.scale.telemetryPerDay" (dict "Size" "25Gi")
*/}}
{{- define "oneuptime.scale.telemetryPerDay" -}}
{{- $storage := include "oneuptime.scale.telemetryStorage" . | fromYaml -}}
{{- $bytes := include "oneuptime.memoryToBytes" .Size | float64 -}}
{{- $daysOnDisk := add1 (int $storage.retentionDays) -}}
{{- printf "%.1f" (divf (mulf $bytes $storage.compression) $daysOnDisk $storage.headroom 1000000000.0) -}}
{{- end -}}

{{/*
What the install notes say about the size an install runs: what scale: auto
chose, and, for an install with no profile that runs as the chart ships it -
one app pod and no autoscaler - what that leaves out and the command that
chooses a profile. An install sized by hand hears nothing. A note, not a
warning: such an install works, so the chart's findings leave it out
(_chart-findings.tpl). Tested in tests/scale-notes_test.yaml.
*/}}
{{- define "oneuptime.scale.notes" -}}
{{- $raw := trim (toString (default "" .Values.scale)) | lower -}}
{{- if eq $raw "auto" -}}
{{- $auto := include "oneuptime.scale.auto" . | fromYaml -}}
{{- $thresholds := include "oneuptime.scale.autoThresholds" . | fromYaml -}}
{{- $rule := list -}}
{{- range $profile := list "medium" "large" "petabyte" -}}
{{- with (index $thresholds $profile) -}}
{{- $rule = append $rule (printf "%s from %s CPUs and %s of memory" $profile (toString .cpu) (toString .memory)) -}}
{{- end -}}
{{- end -}}
{{- if eq $auto.from "stored" }}

Sizing: scale: auto runs {{ $auto.profile }}, which it chose from {{ $auto.chosenFrom }}. The ConfigMap {{ .Release.Name }}-scale-auto keeps that choice however the cluster changes: delete it, and the next helm upgrade chooses again.
{{- else if eq $auto.from "nodes" }}

Sizing: scale: auto chose {{ $auto.profile }}, from {{ $auto.chosenFrom }} ({{ join "; " $rule }}; small below that). The ConfigMap {{ .Release.Name }}-scale-auto keeps that choice however the cluster changes: delete it, and the next helm upgrade chooses again.
{{- else }}

Sizing: scale: auto runs small, since this render could not see the cluster's nodes. The first helm upgrade that sees them chooses.
{{- end }}
{{- else if not $raw -}}
{{- $replicas := int (include "oneuptime.effectiveReplicaCount" (dict "Values" .Values "Service" "app" "Configured" .Values.app.replicaCount "StockDefault" 1 "Fallback" .Values.deployment.replicaCount)) -}}
{{- $hpa := and (not .Values.app.disableAutoscaler) (eq (include "oneuptime.autoscalingEnabled" (dict "Values" .Values "Override" .Values.app.autoscaling)) "true") -}}
{{- $keda := and (not .Values.app.disableAutoscaler) .Values.keda.enabled .Values.app.keda.enabled -}}
{{- if and .Values.app.enabled (not .Values.deployment.disableDeployments) (eq $replicas 1) (not $hpa) (not $keda) -}}
{{- $volume := "" -}}
{{- range ((include "oneuptime.persistence.volumes" . | fromYaml).volumes) -}}
{{- if eq .service "clickhouse" -}}
{{- $volume = (include "oneuptime.persistence.state" (dict "Root" $ "Service" "clickhouse") | fromYaml).render -}}
{{- end -}}
{{- end -}}
{{- $storage := include "oneuptime.scale.telemetryStorage" . | fromYaml -}}
{{- $helmUpgrade := printf "helm upgrade %s oneuptime/oneuptime --namespace %s --version %s" .Release.Name .Release.Namespace .Chart.Version }}

Sizing: no scale profile, so OneUptime runs one pod of each service, with no autoscaling{{ if $volume }}, and keeps telemetry on a {{ $volume }} ClickHouse volume, with room for about {{ include "oneuptime.scale.telemetryPerDay" (dict "Size" $volume) }} GB of it a day, before compression, for the {{ $storage.retentionDays }} days projects keep it by default{{ end }}. That suits a trial. To size OneUptime for one team, choose small; for production, medium; or auto, to have the chart choose from your nodes:

  {{ $helmUpgrade }} --reset-then-reuse-values --set scale=small

With Helm before 3.14, set scale in the values file you install with, and run helm upgrade with it. docs/sizing.md says what each profile runs.
{{- end -}}
{{- end -}}
{{- end -}}
