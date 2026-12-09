{{/*
Whether this release renders with an older chart's defaults, for the warning
in NOTES.txt (#12863). The kubernetes-agent chart's _stale-defaults.tpl works
the same way.

`helm upgrade --reuse-values` renders the new chart with the previous
release's values, and those include the defaults of the chart the release
came from: Helm replaces the new chart's values.yaml with the previous
release's computed values (pkg/action/upgrade.go, reuseValues:
`chart.Values = oldVals`). The published chart pins image.tag to its own
version (the release workflow stamps it), so after --reuse-values the release
keeps the previous chart's image.tag: it runs the previous OneUptime version
under this chart's templates, and nothing said so. --reset-then-reuse-values
(Helm 3.14+) starts from this chart's values.yaml and merges only the values
somebody set (the release's stored config, what `helm get values` prints),
and so does `-f` with that output.

A template only sees the merged values: never which of them somebody set,
and never this chart's own values.yaml once --reuse-values has replaced it.
chartDefaultsVersion is how the two are told apart. values.yaml carries this
chart's version in it (the release workflow stamps it beside image.tag), so
it is .Chart.Version whenever the values come from this chart's values.yaml,
and an older chart's version (or nothing, for a chart from before the key)
when they come from that chart's.

What it cannot tell:
  - A value somebody set on purpose. A release that took this chart's
    defaults (a fresh install, --reset-then-reuse-values, -f) never warns,
    whatever image.tag it sets, so a deliberate pin is never reported. A
    release that kept an older chart's defaults reports any image.tag but
    this chart's own version; the fix keeps a pinned value pinned, so the
    notes say so rather than guessing.
  - A values file that copies an older chart's values.yaml (or `helm get
    values --all`) pins that chart's chartDefaultsVersion with the rest of
    its defaults, and warns on every upgrade until the file keeps only what
    was changed.
  - A chart rendered from a source checkout carries Chart.yaml's version on
    both sides, so it never warns.

Returns JSON:
  stale            bool    the values come from another chart's values.yaml
  from             string  their chartDefaultsVersion, "" when there is none
  imageTagStale    bool    stale, and image.tag is not this chart's version
  imageTag         string  the image.tag the release runs
  defaultImageTag  string  the image.tag this chart's values.yaml pins: its
                           version, "+" written "-" as the image tags are
Usage: {{- $defaults := include "oneuptime.staleDefaults" . | fromJson }}
*/}}
{{- define "oneuptime.staleDefaults" -}}
{{- $from := toString (.Values.chartDefaultsVersion | default "") -}}
{{- $stale := ne $from (toString .Chart.Version) -}}
{{- $defaultImageTag := replace "+" "-" (toString .Chart.Version) -}}
{{- $imageTag := toString ((.Values.image | default dict).tag | default "release") -}}
{{- /* An enterprise-edition tag is the same version with a prefix. */ -}}
{{- $imageTagStale := and $stale (ne (trimPrefix "enterprise-" $imageTag) $defaultImageTag) -}}
{{- dict "stale" $stale "from" $from "imageTagStale" $imageTagStale "imageTag" $imageTag "defaultImageTag" $defaultImageTag | toJson -}}
{{- end -}}
