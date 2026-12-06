{{/*
=============================================================================
Which profile `scale: auto` runs, and what the install notes say about the
size an install runs (#12916). The profiles themselves, and the numbers
these read, are in templates/_scale-profiles.tpl.

`scale: auto` chooses small or medium from the cluster's nodes, once, and
keeps the choice. The first render that can see the nodes adds up the CPU
and memory that the nodes OneUptime can run on - Ready, not cordoned, and
with no NoSchedule or NoExecute taint - have to allocate, and takes the
largest profile of oneuptime.scale.autoThresholds that they hold, or small.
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
{{- range $node := $nodes -}}
{{- $usable := not (dig "spec" "unschedulable" false $node) -}}
{{- range (dig "spec" "taints" list $node) -}}
{{- if has (toString .effect) (list "NoSchedule" "NoExecute") -}}
{{- $usable = false -}}
{{- end -}}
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
{{- if $count -}}
{{- $_ := set $answer "chosenFrom" (printf "%d %s OneUptime can run on, with %.1f CPUs and %.1f GiB of memory to allocate" $count (ternary "node" "nodes" (eq $count 1)) (divf $cpu 1000.0) (divf $memory 1073741824.0)) -}}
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
