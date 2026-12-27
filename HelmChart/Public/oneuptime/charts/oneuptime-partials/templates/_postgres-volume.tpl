{{/*
THE SIZE OF POSTGRESQL'S VOLUME, TOLD TO THE APP (#12766).

OneUptime Health says how full PostgreSQL's volume is, and its capacity emails
warn before it fills. PostgreSQL says what its databases and WAL take, but not
how big the disk under them is. The chart knows, and tells every pod:

  - POSTGRES_VOLUME_SIZE_BYTES: the size, in bytes;
  - POSTGRES_VOLUME_SIZE_SETTING: the value that sets it, which OneUptime
    Health names in its fix.

It is the volume of the PostgreSQL the app connects to, as DATABASE_HOST picks
it:

  - CloudNativePG: postgresOperator.cnpg.persistence.size, which CloudNativePG
    grows its volumes to;
  - the chart's own PostgreSQL: its claim's size - what the values ask for once
    an explicitly bigger size grows the claim in place
    (oneuptime.persistence.state, templates/storage-grow.yaml), else the size
    its StatefulSet was created with - or the live claim's own capacity where
    that is bigger, grown by hand or by an earlier upgrade;
  - an external PostgreSQL: externalPostgres.volumeSize, when it is set.

Neither is set where the size is not known: OneUptime Health then says nothing
of PostgreSQL's disk, rather than "unknown". lookup returns nothing under
`helm template`, which then renders the size the values ask for.

Usage: include "oneuptime.postgres.volume" $ | fromYaml, with bytes ("" when
not known) and setting.
*/}}
{{- define "oneuptime.postgres.volume" -}}
{{- $size := "" -}}
{{- $setting := "" -}}
{{- if eq (include "oneuptime.postgres.onCnpg" .) "true" -}}
{{- $persistence := .Values.postgresOperator.cnpg.persistence | default dict -}}
{{- $size = include "oneuptime.effectivePersistenceSize" (dict "Values" .Values "Service" "postgresql" "Configured" ($persistence.size | default "25Gi") "StockDefault" "25Gi") -}}
{{- $setting = "postgresOperator.cnpg.persistence.size" -}}
{{- else if .Values.postgresql.enabled -}}
{{- $state := include "oneuptime.persistence.state" (dict "Root" . "Service" "postgresql") | fromYaml -}}
{{- $size = toString $state.render -}}
{{- if $state.grow -}}
{{- $size = toString $state.desired -}}
{{- end -}}
{{- $claim := lookup "v1" "PersistentVolumeClaim" .Release.Namespace (printf "data-%s-postgresql-0" .Release.Name) -}}
{{- $claimSize := toString (dig "status" "capacity" "storage" "" ($claim | default dict)) -}}
{{- if and $claimSize $size (gt (include "oneuptime.memoryToBytes" $claimSize | int64) (include "oneuptime.memoryToBytes" $size | int64)) -}}
{{- $size = $claimSize -}}
{{- end -}}
{{- $setting = "postgresql.primary.persistence.size" -}}
{{- else if not (kindIs "invalid" .Values.externalPostgres.volumeSize) -}}
{{- $size = toString .Values.externalPostgres.volumeSize -}}
{{- $setting = "externalPostgres.volumeSize" -}}
{{- end -}}
{{- $bytes := "" -}}
{{- if $size -}}
{{- $parsed := include "oneuptime.memoryToBytes" $size | int64 -}}
{{- if gt $parsed 0 -}}
{{- $bytes = toString $parsed -}}
{{- end -}}
{{- end -}}
{{- toYaml (dict "bytes" $bytes "setting" $setting) -}}
{{- end -}}

{{/*
The environment that tells the app the size of PostgreSQL's volume: none
where it is not known, and none where the pod's merged extraEnv (ExtraEnv)
tells it. That is how to give the size of the disk under a claim whose storage
does not hold it to its size, such as local-path, hostPath or NFS (#18508).
Included by oneuptime.env.runtime, beside the database's address.
*/}}
{{- define "oneuptime.postgres.volume.env" -}}
{{- if not (has "POSTGRES_VOLUME_SIZE_BYTES" (include "oneuptime.extraEnvNames" (dict "ExtraEnv" .ExtraEnv) | fromJson).names) }}
{{- $volume := include "oneuptime.postgres.volume" . | fromYaml }}
{{- if $volume.bytes }}
- name: POSTGRES_VOLUME_SIZE_BYTES
  value: {{ $volume.bytes | quote }}
- name: POSTGRES_VOLUME_SIZE_SETTING
  value: {{ $volume.setting | quote }}
{{- end }}
{{- end }}
{{- end -}}
