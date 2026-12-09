{{/*
OneUptime's own metrics for a Prometheus to scrape (#12831): the helpers the
app, worker, critical-worker, telemetry-writer, ingest and probe templates
include, and templates/metrics.yaml. Every one renders nothing while metrics
are off, so a pod spec is then exactly what it was before.
*/}}

{{/*
Whether the pods serve their metrics: metrics.prometheus.enabled, or
metrics.serviceMonitor.enabled, whose ServiceMonitor has nothing to scrape
otherwise. Renders "true" or nothing.
*/}}
{{- define "oneuptime.metrics.endpointEnabled" -}}
{{- $metrics := .Values.metrics | default dict -}}
{{- if or ($metrics.prometheus | default dict).enabled ($metrics.serviceMonitor | default dict).enabled -}}
true
{{- end -}}
{{- end }}

{{/*
The port they are served on: metrics.prometheus.port, 9464 when empty.
*/}}
{{- define "oneuptime.metrics.port" -}}
{{- ((.Values.metrics | default dict).prometheus | default dict).port | default 9464 -}}
{{- end }}

{{/*
Whether one workload serves them: the endpoint turned on, and the workload's
own telemetry not turned off (DisableTelemetry, its
disableTelemetryCollection), as Telemetry.init then records none. Renders
"true" or nothing.
Usage:
  include "oneuptime.metrics.served" (dict "Values" $.Values "DisableTelemetry" $.Values.worker.disableTelemetryCollection)
*/}}
{{- define "oneuptime.metrics.served" -}}
{{- if and (include "oneuptime.metrics.endpointEnabled" .) (ne (toString .DisableTelemetry) "true") -}}
true
{{- end -}}
{{- end }}

{{/*
The pod's setting: OPENTELEMETRY_PROMETHEUS_PORT, which Telemetry.init serves
the metrics on. Included with `with`, so that nothing at all, not even an
empty line, is rendered while off:
  with (include "oneuptime.metrics.env" (dict "Values" $.Values "DisableTelemetry" $.Values.app.disableTelemetryCollection))
*/}}
{{- define "oneuptime.metrics.env" -}}
{{- if include "oneuptime.metrics.served" . -}}
- name: OPENTELEMETRY_PROMETHEUS_PORT
  value: {{ include "oneuptime.metrics.port" . | quote }}
{{- end }}
{{- end }}

{{/*
The container's port of that name, which the workload's metrics Service and
the ServiceMonitor reach. Usage as oneuptime.metrics.env, in ports.
*/}}
{{- define "oneuptime.metrics.containerPort" -}}
{{- if include "oneuptime.metrics.served" . -}}
- containerPort: {{ include "oneuptime.metrics.port" . }}
  protocol: TCP
  name: metrics
{{- end }}
{{- end }}

{{/*
The workloads that serve their metrics, as a YAML list of their names: app,
worker, critical-worker (#12914), telemetry-writer, ingest and probe-<key>,
each when it is deployed and its telemetry is not turned off. Each name is the
workload's own Service name after the release's, and its pods' app label.
*/}}
{{- define "oneuptime.metrics.workloads" -}}
{{- $workloads := list -}}
{{- if include "oneuptime.metrics.endpointEnabled" . -}}
{{- if not .Values.deployment.disableDeployments -}}
{{- if and .Values.app.enabled (include "oneuptime.metrics.served" (dict "Values" .Values "DisableTelemetry" .Values.app.disableTelemetryCollection)) -}}
{{- $workloads = append $workloads "app" -}}
{{- end -}}
{{- if and (eq (include "oneuptime.worker.enabled" (dict "Values" .Values)) "true") (include "oneuptime.metrics.served" (dict "Values" .Values "DisableTelemetry" .Values.worker.disableTelemetryCollection)) -}}
{{- $workloads = append $workloads "worker" -}}
{{- end -}}
{{- if and (eq (include "oneuptime.criticalWorker.enabled" (dict "Values" .Values)) "true") (include "oneuptime.metrics.served" (dict "Values" .Values "DisableTelemetry" .Values.criticalWorker.disableTelemetryCollection)) -}}
{{- $workloads = append $workloads "critical-worker" -}}
{{- end -}}
{{- if and (eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" .Values)) "true") (include "oneuptime.metrics.served" (dict "Values" .Values "DisableTelemetry" .Values.telemetryWriter.disableTelemetryCollection)) -}}
{{- $workloads = append $workloads "telemetry-writer" -}}
{{- end -}}
{{- if and (eq (include "oneuptime.ingest.enabled" (dict "Values" .Values)) "true") (include "oneuptime.metrics.served" (dict "Values" .Values "DisableTelemetry" .Values.ingest.disableTelemetryCollection)) -}}
{{- $workloads = append $workloads "ingest" -}}
{{- end -}}
{{- range $key, $val := .Values.probes -}}
{{- if and (or (not (hasKey $val "enabled")) $val.enabled) (include "oneuptime.metrics.served" (dict "Values" $.Values "DisableTelemetry" $val.disableTelemetryCollection)) -}}
{{- $workloads = append $workloads (printf "probe-%s" $key) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toYaml $workloads -}}
{{- end }}

{{/*
The labels of a metrics Service, the ServiceMonitor, the PrometheusRule and
the dashboard's ConfigMap: the chart's own, and Labels (a value's labels,
such as release: kube-prometheus-stack), which win.
Usage:
  include "oneuptime.metrics.labels" (dict "Release" $.Release "Labels" $.Values.metrics.serviceMonitor.labels)
*/}}
{{- define "oneuptime.metrics.labels" -}}
{{- $labels := dict "app.kubernetes.io/part-of" "oneuptime" "app.kubernetes.io/managed-by" "Helm" "app.kubernetes.io/instance" .Release.Name "app.kubernetes.io/component" "metrics" "appname" "oneuptime" -}}
{{- toYaml (mergeOverwrite $labels (.Labels | default dict)) -}}
{{- end }}

{{/*
The series of this release, as the ServiceMonitor scrapes them: Prometheus
Operator names each target's job after its Service,
<release>-<workload>-metrics, and labels it with the namespace. Every rule in
templates/metrics.yaml reads its metrics with this, so it never counts
another release's, or another application's metric of the same name.
*/}}
{{- define "oneuptime.metrics.ruleSelector" -}}
namespace="{{ .Release.Namespace }}", job=~"{{ .Release.Name }}-.+-metrics"
{{- end }}
