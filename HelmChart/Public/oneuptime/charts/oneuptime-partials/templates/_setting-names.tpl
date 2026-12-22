{{/*
The extraEnv entries that name no setting OneUptime reads (#12879), as
{"names": ["PROVISON_SSL (extraEnv)", "LOG_LEVL (app.extraEnv)"]}.

Such an entry is in the pod spec and does nothing: PROVISON_SSL=true leaves
HTTPS off, and nothing used to say so. files/setting-names.txt lists every
setting OneUptime reads, one a line; npm run generate-settings makes it from
Scripts/Settings/Config/Settings.ts and the code that reads them, and a test
fails when it drifts. A name there ending with * is a family of names that
begin so (OTEL_*), and NAME_FILE is the file a setting is read from in its
place (#12881). A setting OneUptime no longer reads is said by
oneuptime.settingsNotRead instead, with why.

Read: the chart-wide extraEnv, and each <service>.extraEnv and
<service>.<name>.extraEnv (probes.<name>.extraEnv), as the templates merge
them (oneuptime.mergeExtraEnv). NOTES.txt says them, and the chart-findings
ConfigMap gives them to OneUptime Health.
*/}}
{{- define "oneuptime.unknownExtraEnvNames" -}}
{{- $known := dict -}}
{{- $families := list -}}
{{- range (splitList "\n" (.Files.Get "files/setting-names.txt")) -}}
{{- $line := trim . -}}
{{- if and $line (not (hasPrefix "#" $line)) -}}
{{- if hasSuffix "*" $line -}}
{{- $families = append $families (trimSuffix "*" $line) -}}
{{- else -}}
{{- $_ := set $known $line true -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- range $name, $why := (include "oneuptime.settingsNotRead.list" . | fromJson).names -}}
{{- $_ := set $known $name true -}}
{{- end -}}
{{- $sources := include "oneuptime.extraEnvSources" . | fromJson -}}
{{- $unknown := list -}}
{{- if $known -}}
{{- range $source := $sources.sources -}}
{{- range $source.names -}}
{{- $name := . -}}
{{- $isKnown := or (hasKey $known $name) (and (hasSuffix "_FILE" $name) (hasKey $known (trimSuffix "_FILE" $name))) -}}
{{- range $families -}}
{{- if hasPrefix . $name -}}
{{- $isKnown = true -}}
{{- end -}}
{{- end -}}
{{- if not $isKnown -}}
{{- $unknown = append $unknown (printf "%s (%s)" $name $source.where) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- dict "names" $unknown | toJson -}}
{{- end -}}

{{/*
Every extraEnv of the values, as {"sources": [{"where": "app.extraEnv",
"names": ["LOG_LEVEL"]}]}: the chart-wide extraEnv, and each
<service>.extraEnv and <service>.<name>.extraEnv, as a list or as the YAML
oneuptime.mergeExtraEnv renders.
*/}}
{{- define "oneuptime.extraEnvSources" -}}
{{- $sources := list (dict "where" "extraEnv" "env" .Values.extraEnv) -}}
{{- range $key, $value := .Values -}}
{{- if kindIs "map" $value -}}
{{- if hasKey $value "extraEnv" -}}
{{- $sources = append $sources (dict "where" (printf "%s.extraEnv" $key) "env" $value.extraEnv) -}}
{{- end -}}
{{- range $child, $childValue := $value -}}
{{- if and (kindIs "map" $childValue) (hasKey $childValue "extraEnv") -}}
{{- $sources = append $sources (dict "where" (printf "%s.%s.extraEnv" $key $child) "env" $childValue.extraEnv) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $named := list -}}
{{- range $source := $sources -}}
{{- $env := $source.env | default list -}}
{{- if kindIs "string" $env -}}
{{- $env = fromYamlArray $env -}}
{{- end -}}
{{- $names := list -}}
{{- range $env -}}
{{- if and (kindIs "map" .) .name -}}
{{- $names = append $names (toString .name) -}}
{{- end -}}
{{- end -}}
{{- $named = append $named (dict "where" $source.where "names" $names) -}}
{{- end -}}
{{- dict "sources" $named | toJson -}}
{{- end -}}

{{/*
files/settings-not-read.txt, as {"names": {"NAME": "why"}, "values":
{"app.nodeMaxHeapMb": {"why": "why", "shipped": ["2048"]}}}: each setting
OneUptime knows that nothing reads any more (#14400), and each value of this
chart's that set one and is gone from it. npm run generate-settings makes
the file from Scripts/Settings/Config/NoLongerRead.ts and the code that reads
settings: a line a setting's name or a value's path, a tab, and why it does
nothing; for a value, then each value a release shipped for it, a tab before
each. A values file copied from a release's values.yaml holds one of those,
which the install did not choose, so it is not named. A * in a value's path
is any key there: probes.*.nodeMaxHeapMb.
*/}}
{{- define "oneuptime.settingsNotRead.list" -}}
{{- $names := dict -}}
{{- $values := dict -}}
{{- range (splitList "\n" (.Files.Get "files/settings-not-read.txt")) -}}
{{- $line := trimSuffix "\r" . -}}
{{- if and (trim $line) (not (hasPrefix "#" $line)) -}}
{{- $columns := splitList "\t" $line -}}
{{- $key := trim (first $columns) -}}
{{- $why := trim (index $columns 1) -}}
{{- if contains "." $key -}}
{{- $_ := set $values $key (dict "why" $why "shipped" (slice $columns 2)) -}}
{{- else -}}
{{- $_ := set $names $key $why -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- dict "names" $names "values" $values | toJson -}}
{{- end -}}

{{/*
What this install sets that OneUptime no longer reads (#14400), as
{"lines": ["FLUENT_LOGS_CONCURRENCY (extraEnv): Nothing in OneUptime read
it."], "names": ["FLUENT_LOGS_CONCURRENCY (extraEnv)", "app.nodeMaxHeapMb"]}:
each extraEnv entry that sets a setting nothing reads, and each value of the
chart's that no longer sets anything, each with why. The server names such a
setting as it starts, and npm run doctor and oneuptime doctor name it in
config.env; NOTES.txt says these, and the chart-findings ConfigMap gives them
to OneUptime Health.
*/}}
{{- define "oneuptime.settingsNotRead" -}}
{{- $list := include "oneuptime.settingsNotRead.list" . | fromJson -}}
{{- $lines := list -}}
{{- $named := list -}}
{{- range $source := (include "oneuptime.extraEnvSources" . | fromJson).sources -}}
{{- range $name := $source.names -}}
{{- if hasKey $list.names $name -}}
{{- $named = append $named (printf "%s (%s)" $name $source.where) -}}
{{- $lines = append $lines (printf "%s (%s): %s" $name $source.where (get $list.names $name)) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- range $path := (keys $list.values | sortAlpha) -}}
{{- $nodes := list (dict "node" $.Values "at" "") -}}
{{- range $segment := splitList "." $path -}}
{{- $next := list -}}
{{- range $nodes -}}
{{- $node := .node -}}
{{- $at := .at -}}
{{- if kindIs "map" $node -}}
{{- if eq $segment "*" -}}
{{- range $key := (keys $node | sortAlpha) -}}
{{- $next = append $next (dict "node" (get $node $key) "at" (ternary $key (printf "%s.%s" $at $key) (eq $at ""))) -}}
{{- end -}}
{{- else if hasKey $node $segment -}}
{{- $next = append $next (dict "node" (get $node $segment) "at" (ternary $segment (printf "%s.%s" $at $segment) (eq $at ""))) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $nodes = $next -}}
{{- end -}}
{{- $value := get $list.values $path -}}
{{- range $nodes -}}
{{- if and (not (kindIs "invalid" .node)) (ne (toString .node) "") (not (has (toString .node) $value.shipped)) -}}
{{- $named = append $named .at -}}
{{- $lines = append $lines (printf "%s: %s" .at $value.why) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- dict "lines" $lines "names" $named | toJson -}}
{{- end -}}
