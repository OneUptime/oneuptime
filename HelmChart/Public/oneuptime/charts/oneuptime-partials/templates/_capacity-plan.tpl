{{/*
What OneUptime Health > Capacity > Plan reads of this release (#12915), as
the app pods' environment (templates/app.yaml).

The plan compares what the server measured - the telemetry a day, what
ClickHouse's disk settles at, the capacity checks - with the scale profiles'
starting tiers (docs/sizing.md), and prints the helm upgrade that moves to
the profile that fits: this release (HELM_RELEASE_NAME), its namespace
(POD_NAMESPACE) and this chart's version, so the upgrade changes the size
alone and not OneUptime. For that it is told:

  ONEUPTIME_SCALE                      scale as set: "", auto or a profile
  ONEUPTIME_SCALE_PROFILE              the profile that runs: the one set, or
                                       the one auto chose; none for the
                                       chart's stock defaults
  ONEUPTIME_HELM_CHART_VERSION         this chart's version
  ONEUPTIME_CLICKHOUSE_VOLUME_SETTING  the value that sizes the volume
                                       ClickHouse keeps its data on, and
  ONEUPTIME_CLICKHOUSE_VOLUME_SIZE     the size the values give it; neither
                                       where the chart runs no ClickHouse
  ONEUPTIME_CLICKHOUSE_SHARDS          the shards the data spreads over

Through the Altinity operator once it serves OneUptime, else the chart's own
ClickHouse StatefulSet: the one the app writes to. The size is what the
values ask for (oneuptime.effectivePersistenceSize); the plan reads the disk
itself where ClickHouse answers. tests/capacity-plan_test.yaml renders each.
*/}}
{{- define "oneuptime.env.capacityPlan" -}}
- name: ONEUPTIME_SCALE
  value: {{ trim (toString (default "" .Values.scale)) | lower | quote }}
- name: ONEUPTIME_SCALE_PROFILE
  value: {{ include "oneuptime.scale" . | default "none" | quote }}
- name: ONEUPTIME_HELM_CHART_VERSION
  value: {{ .Chart.Version | quote }}
{{- if include "oneuptime.clickhouse.onAltinity" . }}
- name: ONEUPTIME_CLICKHOUSE_VOLUME_SETTING
  value: "clickhouseOperator.altinity.persistence.size"
- name: ONEUPTIME_CLICKHOUSE_VOLUME_SIZE
  value: {{ include "oneuptime.effectivePersistenceSize" (dict "Values" .Values "Service" "clickhouse" "Configured" ((((.Values.clickhouseOperator).altinity).persistence).size | default "25Gi") "StockDefault" "25Gi") | quote }}
- name: ONEUPTIME_CLICKHOUSE_SHARDS
  value: {{ include "oneuptime.altinity.shards" . | quote }}
{{- else if include "oneuptime.clickhouse.standalone" . }}
- name: ONEUPTIME_CLICKHOUSE_VOLUME_SETTING
  value: "clickhouse.persistence.size"
- name: ONEUPTIME_CLICKHOUSE_VOLUME_SIZE
  value: {{ include "oneuptime.effectivePersistenceSize" (dict "Values" .Values "Service" "clickhouse" "Configured" (toString .Values.clickhouse.persistence.size) "StockDefault" "25Gi") | quote }}
- name: ONEUPTIME_CLICKHOUSE_SHARDS
  value: "1"
{{- end }}
{{- end -}}
