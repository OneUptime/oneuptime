{{/*
The extraEnv entries that name no setting OneUptime reads (#12879), as
{"names": ["PROVISON_SSL (extraEnv)", "LOG_LEVL (app.extraEnv)"]}.

Such an entry is in the pod spec and does nothing: PROVISON_SSL=true leaves
HTTPS off, and nothing used to say so. files/setting-names.txt lists every
setting OneUptime reads, one a line; npm run generate-settings makes it from
packages/Common/Server/Config/Settings.ts, and a test fails when it drifts.
A name there ending with * is a family of names that begin so (OTEL_*), and
NAME_FILE is the file a setting is read from in its place (#12881).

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
{{- $unknown := list -}}
{{- if $known -}}
{{- range $source := $sources -}}
{{- $env := $source.env | default list -}}
{{- if kindIs "string" $env -}}
{{- $env = fromYamlArray $env -}}
{{- end -}}
{{- range $env -}}
{{- if and (kindIs "map" .) .name -}}
{{- $name := toString .name -}}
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
{{- end -}}
{{- dict "names" $unknown | toJson -}}
{{- end -}}
