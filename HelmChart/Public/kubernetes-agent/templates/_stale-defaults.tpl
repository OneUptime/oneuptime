{{/*
Whether this release renders with an older chart's defaults, for the warning
at the end of NOTES.txt.

`helm upgrade --reuse-values` renders the new chart with the previous
release's values, and those include the defaults of the chart the release
came from: Helm replaces the new chart's values.yaml with the previous
release's computed values (pkg/action/upgrade.go, reuseValues:
`chart.Values = oldVals`). So a default this chart changed (the OBI and
collector image tags) or added (a new key) never applies. --reset-then-reuse-values (Helm
3.14+) starts from this chart's values.yaml and merges only the values
somebody set (the release's stored config, what `helm get values` prints),
and so does `-f` with that output.

A template only sees the merged values: never which of them somebody set,
and never this chart's own values.yaml once --reuse-values has replaced it
(Helm keeps values.yaml out of .Files). chartDefaultsVersion is how the two
are told apart. values.yaml carries this chart's version in it (the release
pipeline stamps it), so it is .Chart.Version whenever the values come from
this chart's values.yaml, and an older chart's version (or nothing, for a
chart from before the key) when they come from that chart's.

What it cannot tell:
  - A value somebody set on purpose. A release that took this chart's
    defaults (a fresh install, --reset-then-reuse-values, -f) never warns,
    whatever its values pin, so a deliberate pin is never reported. A release
    that kept an older chart's defaults reports a pinned OBI tag the same as
    a carried-over one; the fix keeps a pinned value pinned, so the notes say
    so rather than guessing.
  - A values file that copies an older chart's values.yaml (or `helm get
    values --all`) pins that chart's chartDefaultsVersion with the rest of its
    defaults, and warns on every upgrade until the file keeps only what was
    changed and an upgrade takes it with -f and no reuse flag (both keep the
    copy the release stored; the notes say so). A copy from a chart before
    the key does not pin it, and is not caught.
  - A chart rendered from a source checkout, or from the copy of the source
    the helm-chart repository gets, carries Chart.yaml's version (not a
    release's) on both sides, so an upgrade between two of them is never
    stale.

Returns JSON:
  stale                   bool    the values come from another chart's
                                  values.yaml
  from                    string  their chartDefaultsVersion, "" when there
                                  is none
  ebpfImageTagStale       bool    stale, eBPF is on, and the OBI tag is not
                                  this chart's default
  ebpfImageTag            string  the OBI tag the DaemonSet runs
  collectorImageTagStale  bool    stale, and the collector tag is not this
                                  chart's default
  collectorImageTag       string  the collector tag the agent runs
  contextPropagationStale bool    stale, eBPF is on, and ebpf.contextPropagation
                                  is not on, which this chart defaults it to
                                  (the charts before shipped it off)
  routeHarvestStale       bool    stale, eBPF is on, and ebpf.routes has no
                                  disabledHarvesters, so OBI still harvests
                                  Node.js routes, which this chart skips
  cadvisorStale           bool    stale, and the node collector scrapes
                                  cAdvisor, which this chart leaves off (the
                                  charts before scraped it by default)
  hostMetricsStale        bool    stale, and the node collector reads the
                                  nodes' OS metrics, which this chart leaves
                                  off (the charts before read them by default)
Usage: {{- $defaults := include "kubernetes-agent.staleDefaults" . | fromJson }}
*/}}
{{- define "kubernetes-agent.staleDefaults" -}}
{{- $from := toString (.Values.chartDefaultsVersion | default "") -}}
{{- $stale := ne $from (toString .Chart.Version) -}}
{{- $ebpf := .Values.ebpf | default dict -}}
{{- /* The test templates/daemonset-ebpf.yaml renders the DaemonSet on. */ -}}
{{- $ebpfOn := (eq (include "kubernetes-agent.ebpfEnabled" .) "true") -}}
{{- $tag := toString (($ebpf.image | default dict).tag | default "") -}}
{{- $ebpfImageTagStale := and $stale $ebpfOn (ne $tag (include "kubernetes-agent.defaultEbpfImageTag" .)) -}}
{{- /* The collector runs whatever else is on: the Deployment always does. */ -}}
{{- $collectorTag := toString ((.Values.image | default dict).tag | default "") -}}
{{- $collectorImageTagStale := and $stale (ne $collectorTag (include "kubernetes-agent.defaultCollectorImageTag" .)) -}}
{{- /* Off the way the DaemonSet reads it: anything but true, a missing key too. */ -}}
{{- $contextPropagationStale := and $stale $ebpfOn (ne (toString $ebpf.contextPropagation) "true") -}}
{{- /* Only a missing key is the old default: [] is a choice to harvest everything. */ -}}
{{- $routeHarvestStale := and $stale $ebpfOn (not (hasKey ($ebpf.routes | default dict) "disabledHarvesters")) -}}
{{- /* On the way configmap-daemonset.yaml reads them: the node collector runs and the flag is set. */ -}}
{{- $nodeMetricsOn := eq (include "kubernetes-agent.daemonSetMetricsEnabled" .) "true" -}}
{{- $cadvisorStale := and $stale $nodeMetricsOn (not (empty ((.Values.cadvisor | default dict).enabled))) -}}
{{- $hostMetricsStale := and $stale (eq (include "kubernetes-agent.hostMetricsEnabled" .) "true") -}}
{{- dict "stale" $stale "from" $from "ebpfImageTagStale" $ebpfImageTagStale "ebpfImageTag" $tag "collectorImageTagStale" $collectorImageTagStale "collectorImageTag" $collectorTag "contextPropagationStale" $contextPropagationStale "routeHarvestStale" $routeHarvestStale "cadvisorStale" $cadvisorStale "hostMetricsStale" $hostMetricsStale | toJson -}}
{{- end -}}

{{/*
The OBI image tag this chart's values.yaml pins (ebpf.image.tag). It is here
as well because a template cannot read values.yaml itself (see above). Move it
with values.yaml: tests/stale-defaults-source_test.yaml fails when the two
differ.
*/}}
{{- define "kubernetes-agent.defaultEbpfImageTag" -}}
v0.14.0
{{- end -}}

{{/*
The collector image tag this chart's values.yaml pins (image.tag), here for
the same reason, and kept equal to it by the same test. The collector configs
read it too (kubernetes-agent.collectorAtLeast) when a tag is not a version.
*/}}
{{- define "kubernetes-agent.defaultCollectorImageTag" -}}
0.165.0
{{- end -}}
