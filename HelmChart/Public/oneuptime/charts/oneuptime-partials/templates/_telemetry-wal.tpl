{{/*
A volume for telemetry's write-ahead log (telemetryWal, #18363), on the pods
that keep one: app, ingest, worker, critical worker and telemetry writer. Each
keeps in it what it accepted until ClickHouse has stored it, under
TELEMETRY_WAL_DIR.

oneuptime.telemetryWal.entries gives the pod's env, volume or volumeMount as a
YAML list of one, by Kind. The merge helpers (oneuptime.mergeExtraEnv and the
two beside it) put it before the values' own extra entries, for the services
that pass "TelemetryWal": their key in the values. A volume or mount of the
values' own wins by the same name or mountPath. It renders nothing without
telemetryWal.volume: the log is then in the pod's /tmp (oneuptime.scratch.entries).
*/}}
{{- define "oneuptime.telemetryWal.mountPath" -}}
/var/lib/oneuptime/telemetry-wal
{{- end -}}

{{- define "oneuptime.telemetryWal.entries" -}}
{{- $wal := ((.Root).Values).telemetryWal | default dict -}}
{{- if and .TelemetryWal $wal.volume -}}
{{- $mountPath := include "oneuptime.telemetryWal.mountPath" . -}}
{{- $entry := dict -}}
{{- if eq .Kind "env" -}}
{{- $entry = dict "name" "TELEMETRY_WAL_DIR" "value" $mountPath -}}
{{- else if eq .Kind "volumeMount" -}}
{{- $entry = dict "name" "telemetry-wal" "mountPath" $mountPath -}}
{{- else -}}
{{- include "oneuptime.telemetryWal.validate" . -}}
{{- $entry = dict "name" "telemetry-wal" -}}
{{- if eq $wal.volume "claim" -}}
{{- $spec := dict "accessModes" (list "ReadWriteOnce") "resources" (dict "requests" (dict "storage" ($wal.size | default "1Gi"))) -}}
{{- with $wal.storageClass | default .Root.Values.global.storageClass -}}
{{- $_ := set $spec "storageClassName" (ternary "" . (eq . "-")) -}}
{{- end -}}
{{- $_ := set $entry "ephemeral" (dict "volumeClaimTemplate" (dict "spec" $spec)) -}}
{{- else -}}
{{- $emptyDir := dict "sizeLimit" ($wal.size | default "1Gi") -}}
{{- if eq $wal.volume "memory" -}}
{{- $_ := set $emptyDir "medium" "Memory" -}}
{{- end -}}
{{- $_ := set $entry "emptyDir" $emptyDir -}}
{{- end -}}
{{- end -}}
{{- $keyField := ternary "mountPath" "name" (eq .Kind "volumeMount") -}}
{{- $taken := false -}}
{{- range (concat (.Global | default list) (.Service | default list)) -}}
{{- if and (kindIs "map" .) (eq (toString (get . $keyField)) (get $entry $keyField)) -}}
{{- $taken = true -}}
{{- end -}}
{{- end -}}
{{- if and $taken (eq .Kind "env") -}}
{{- fail (printf "telemetryWal.volume (%s) gives the write-ahead log a volume of its own, and TELEMETRY_WAL_DIR in extraEnv keeps it elsewhere. Remove one of the two." $wal.volume) -}}
{{- end -}}
{{- if not $taken -}}
{{- toYaml (list $entry) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Refuses a volume the log of a service does not fit in, while rendering. The log
takes up to four times the service's telemetryFanInMaxPendingBytes (WalConfig,
rust/crates/ou-db-ch/src/wal.rs), and beside it a segment it writes anew and
two files of the rows ClickHouse refused, of 32 MiB each: a pod whose volume on
the node's disk is over its size is evicted. A volume in memory counts towards
the pod's memory limit, so that has to leave 1 GiB for OneUptime itself.
*/}}
{{- define "oneuptime.telemetryWal.validate" -}}
{{- $values := .Root.Values -}}
{{- $size := $values.telemetryWal.size | default "1Gi" -}}
{{- $sizeBytes := include "oneuptime.memoryToBytes" $size | int64 -}}
{{- $fanIn := index $values (ternary "worker" .TelemetryWal (eq .TelemetryWal "criticalWorker")) | default dict -}}
{{- $pending := dig "telemetryFanInMaxPendingBytes" 134217728 $fanIn | int64 -}}
{{- $needed := add (mul 4 $pending) 100663296 -}}
{{- if lt $sizeBytes $needed -}}
{{- fail (printf "telemetryWal.size is %s, and the write-ahead log of %s takes up to %d MiB: four times the %d MiB of telemetry its pods let wait for ClickHouse (telemetryFanInMaxPendingBytes), and 96 MiB beside it. Raise telemetryWal.size, or lower telemetryFanInMaxPendingBytes." $size .TelemetryWal (div (add $needed 1048575) 1048576) (div $pending 1048576)) -}}
{{- end -}}
{{- if eq $values.telemetryWal.volume "memory" -}}
{{- $resources := include "oneuptime.effectiveResources" (dict "Values" $values "Service" .TelemetryWal "Configured" (index $values .TelemetryWal).resources) | fromYaml -}}
{{- $limit := ($resources.limits | default dict).memory -}}
{{- if and $limit (lt (include "oneuptime.memoryToBytes" $limit | int64) (add $sizeBytes 1073741824)) -}}
{{- fail (printf "telemetryWal.volume is memory: what the write-ahead log holds, up to telemetryWal.size (%s), counts towards the memory limit of %s's pods, which is %s and has to be at least 1Gi above it. Raise %s.resources.limits.memory, or set telemetryWal.volume to disk or claim." $size .TelemetryWal $limit .TelemetryWal) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The group that a claimed volume belongs to, so that the user of OneUptime's
image can write to it: a new file system is root's. OpenShift gives every pod a
group itself. An emptyDir needs none.
*/}}
{{- define "oneuptime.telemetryWal.fsGroup" -}}
{{- if and .TelemetryWal (eq (toString ((.Values.telemetryWal) | default dict).volume) "claim") (ne (include "oneuptime.platformPreset" .) "openshift") -}}
{{- (include "oneuptime.securityContext.users" . | fromYaml).node.fsGroup -}}
{{- end -}}
{{- end -}}
