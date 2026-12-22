{{/*
The pods a LOG_LEVEL in extraEnv sets the log level of, where it is not the
level logLevel and the service's own logLevel give them (#13019).

Every pod that runs OneUptime's code gets one LOG_LEVEL from the chart: its
service's own logLevel (app.logLevel, worker.logLevel, probes.<name>.logLevel
and the like), or else logLevel. Before those, a LOG_LEVEL in extraEnv or in
a service's extraEnv was the way to give one service its own level, and it
still wins, as it always did: the chart then writes no LOG_LEVEL of its own
into that pod (oneuptime.extraEnvNames), so it has one. But changing logLevel,
or the service's own, then does nothing for that pod, and nothing else says
why. NOTES.txt and the chart-findings ConfigMap (log-level-in-extra-env) say
it, with the move to make. Not where extraEnv names the level the values
give: nothing is hidden there.

Each pod as its template merges its extraEnv (oneuptime.mergeExtraEnv): the
service's own entry wins over the chart-wide one, and the global Runner
reads only its own. A level is compared as OneUptime reads it
(oneuptime.logLevel.read).

Returns {"lines": [...], "settings": [...]}: one sentence for each kind of
hidden level, the pods that share it together, and the extraEnv settings
that set them, the chart-wide one first. Both empty when nothing is hidden.
tests/log-level_test.yaml.
*/}}
{{- define "oneuptime.logLevel.inExtraEnv" -}}
{{- $values := .Values -}}
{{- $pods := list -}}
{{- if not $values.deployment.disableDeployments -}}
{{- $rotation := $values.encryptionSecretRotation | default dict -}}
{{- $services := list
  (dict "name" "app" "values" $values.app "on" $values.app.enabled)
  (dict "name" "worker" "values" $values.worker "on" (eq (include "oneuptime.worker.enabled" (dict "Values" $values)) "true"))
  (dict "name" "criticalWorker" "values" $values.criticalWorker "on" (eq (include "oneuptime.criticalWorker.enabled" (dict "Values" $values)) "true"))
  (dict "name" "telemetryWriter" "values" $values.telemetryWriter "on" (eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" $values)) "true"))
  (dict "name" "ingest" "values" $values.ingest "on" (eq (include "oneuptime.ingest.enabled" (dict "Values" $values)) "true"))
  (dict "name" "home" "values" $values.home "on" $values.home.enabled "ownLevel" false)
  (dict "name" "nginx" "values" $values.nginx "on" $values.nginx.enabled "ownLevel" false)
  (dict "name" "migrate" "values" $values.migrate "on" $values.migrate.enabled "ownLevel" false)
  (dict "name" "encryptionSecretRotation" "values" (dict) "on" $rotation.runJob "ownLevel" false)
  (dict "name" "testServer" "values" $values.testServer "on" $values.testServer.enabled "ownLevel" false)
  (dict "name" "cronJobs.e2e" "values" $values.cronJobs.e2e "on" $values.cronJobs.e2e.enabled "ownLevel" false)
  (dict "name" "globalRunner" "values" $values.globalRunner "on" $values.globalRunner.enabled "global" false)
-}}
{{- range $services -}}
{{- if .on -}}
{{- $service := .values | default dict -}}
{{- $pods = append $pods (dict
  "name" .name
  "extraEnv" $service.extraEnv
  "global" (ne (toString .global) "false")
  "logLevel" (ternary "" ($service.logLevel | default "") (eq (toString .ownLevel) "false"))
) -}}
{{- end -}}
{{- end -}}
{{- range $key, $probe := ($values.probes | default dict) -}}
{{- $probe = $probe | default dict -}}
{{- if or (not (hasKey $probe "enabled")) $probe.enabled -}}
{{- $pods = append $pods (dict
  "name" (printf "probes.%s" $key)
  "extraEnv" $probe.extraEnv
  "global" true
  "logLevel" ($probe.logLevel | default "")
) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $groups := dict -}}
{{- range $pod := $pods -}}
{{- $entry := dict -}}
{{- $from := "" -}}
{{- $sources := list (dict "env" $pod.extraEnv "from" (printf "%s.extraEnv" $pod.name)) -}}
{{- if $pod.global -}}
{{- $sources = append $sources (dict "env" $values.extraEnv "from" "extraEnv") -}}
{{- end -}}
{{- range $source := $sources -}}
{{- if not $from -}}
{{- $env := $source.env | default list -}}
{{- if kindIs "string" $env -}}
{{- $env = fromYamlArray $env -}}
{{- end -}}
{{- range $env -}}
{{- if and (kindIs "map" .) (eq (toString .name) "LOG_LEVEL") -}}
{{- $entry = . -}}
{{- $from = $source.from -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if $from -}}
{{- /* "" for a LOG_LEVEL read from elsewhere (valueFrom), which the chart cannot see. */ -}}
{{- $level := "" -}}
{{- if or (hasKey $entry "value") (not (hasKey $entry "valueFrom")) -}}
{{- $level = include "oneuptime.logLevel.read" $entry.value -}}
{{- end -}}
{{- $setting := ternary (printf "%s.logLevel" $pod.name) "logLevel" (ne $pod.logLevel "") -}}
{{- $given := include "oneuptime.logLevel.read" ($pod.logLevel | default $values.logLevel) -}}
{{- if ne $level $given -}}
{{- /* The chart-wide extraEnv's first, then the services' own. */ -}}
{{- $key := printf "%s|%s|%s|%s|%s" (ternary "0" "1" (eq $from "extraEnv")) $from $level $setting $given -}}
{{- $_ := set $groups $key (append (get $groups $key | default list) $pod.name) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $lines := list -}}
{{- $settings := list -}}
{{- range $key := keys $groups | sortAlpha -}}
{{- $parts := splitList "|" $key -}}
{{- $from := index $parts 1 -}}
{{- $level := index $parts 2 -}}
{{- $setting := index $parts 3 -}}
{{- $given := index $parts 4 -}}
{{- $names := get $groups $key -}}
{{- $named := first $names -}}
{{- if gt (len $names) 1 -}}
{{- $named = printf "%s and %s" (join ", " (initial $names)) (last $names) -}}
{{- end -}}
{{- $one := eq (len $names) 1 -}}
{{- $at := ternary (printf "at %s, from the LOG_LEVEL in %s" $level $from) (printf "at the level the LOG_LEVEL in %s reads with valueFrom" $from) (ne $level "") -}}
{{- $lines = append $lines (printf "%s %s %s, not at %s, which %s gives %s." $named (ternary "logs" "log" $one) $at $given $setting (ternary "it" "them" $one)) -}}
{{- $settings = append $settings $from -}}
{{- end -}}
{{- dict "lines" $lines "settings" (uniq $settings) | toJson -}}
{{- end -}}

{{/*
A LOG_LEVEL as OneUptime reads it (Common/Server/EnvironmentConfig.ts,
#12873): in any case and without the spaces around it, WARNING as WARN, and
anything that names no level, unset and empty included, as INFO.
*/}}
{{- define "oneuptime.logLevel.read" -}}
{{- $level := upper (trim (toString (. | default ""))) -}}
{{- if eq $level "WARNING" -}}
{{- $level = "WARN" -}}
{{- end -}}
{{- if not (has $level (list "DEBUG" "INFO" "WARN" "ERROR" "OFF")) -}}
{{- $level = "INFO" -}}
{{- end -}}
{{- $level -}}
{{- end -}}
