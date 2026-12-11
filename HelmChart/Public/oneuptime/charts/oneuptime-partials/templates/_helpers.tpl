{{/*
Renders a value that contains a template.
Usage:
{{ include "oneuptime.renderTemplate" ( dict "value" .Values.path.to.the.Value "context" $) }}
*/}}
{{- define "oneuptime.renderTemplate" -}}
    {{- if typeIs "string" .value }}
        {{- tpl .value .context }}
    {{- else }}
        {{- tpl (.value | toYaml) .context }}
    {{- end }}
{{- end -}}

{{/*
A setting handed to a pod as an env value, for an env entry's value line:
  value: {{ include "oneuptime.envValue" $.Values.<the setting> }}
It is written as a double-quoted string, which YAML reads back exactly. Written
unquoted, YAML read the value by its own rules: ': ' failed the render, ' #'
started a comment that silently dropped the rest of a credential, and a
leading '*', '&' or '!' was an alias, an anchor or a tag (#7163). The
whitespace around the value is left out, as YAML always left it out of an
unquoted value, so a key read from a file with its final newline (helm
--set-file, Terraform's file()) is still the key the pods had before. An
unset value renders nothing - an empty env value - as it always did.
Tests/Ops/HelmEnvValuesQuoted.test.js holds every env value of the chart to it.
*/}}
{{- define "oneuptime.envValue" -}}
{{- if not (kindIs "invalid" .) -}}
{{- toString . | trim | quote -}}
{{- end -}}
{{- end -}}

{{/*
The app.kubernetes.io/name label of a resource the chart names after its own
app (ClickHouse's), for that resource's metadata.labels:
  app.kubernetes.io/name: {{ include "oneuptime.appNameLabel" (dict "name" "clickhouse" "root" $) }}
It is that name, except in the Google Cloud Marketplace edition
(enterpriseMarketplace.provider "google-cloud"), where it is the app's name,
quoted so that a name of digits stays a string. Google's deployer labels
every resource without an app.kubernetes.io/name with the app's name, and
the console's Applications page lists an app's components by that label: a
resource labelled "clickhouse" was left out of the list and of the app's
status (#10989). Selectors and pod labels keep the name, so Services and
StatefulSets select the same pods, and a StatefulSet's selector, which
cannot change, stays as it was.
*/}}
{{- define "oneuptime.appNameLabel" -}}
{{- if eq ((.root.Values.enterpriseMarketplace).provider | default "") "google-cloud" -}}
{{- .root.Release.Name | quote -}}
{{- else -}}
{{- .name -}}
{{- end -}}
{{- end -}}

{{/*
The password of a database you run yourself (externalPostgres.password,
externalValkey.password, externalClickhouse.password), as the chart stores it
in the Secret the pods read it from:
  password: {{ include "oneuptime.passwordValue" $.Values.externalPostgres.password }}
It is written without the line ending at the end of the file it was read from
(helm --set-file, Terraform's file()), one "\n" or "\r\n", and otherwise
exactly as set (#7911). Stored with that line ending, the app and pgbouncer
presented "password\n", which no database takes for "password", while the
username beside it, read through oneuptime.envValue, worked. Only that one line
ending goes, unlike the whitespace oneuptime.envValue leaves out of a key: a
password may begin or end with a space on purpose, and the database knows it
with that space. The passwords of the built-in databases are not written
through this: their server and the pods read the same Secret, so a password
kept with a newline works, and the server keeps the one it started with.
Double-quoted, as YAML reads it back exactly. An unset value renders nothing.
*/}}
{{- define "oneuptime.passwordValue" -}}
{{- if not (kindIs "invalid" .) -}}
{{- regexReplaceAll `\r?\n\z` (toString .) "" | quote -}}
{{- end -}}
{{- end -}}

{{/*
Refuses a host OneUptime cannot be opened at, with the value to set, and
renders nothing:
  {{- include "oneuptime.validateHost" $ }}
host is a domain name or an IPv4 address, with or without :port, or an IPv6
address in brackets, with or without :port after them: [2001:db8::1],
[2001:db8::1]:8080. A web address writes an IPv6 host so, a browser names it
so in the Host of every request, and the app builds every link from host.
Without brackets it never worked (#8022): nginx answers 400 to a Host of
2001:db8::1 and never takes a request for a server of that name, and every
link read http://2001:db8::1/..., which no browser opens. Nor are the
brackets put in here: 2001:db8::1:8080 is an address of its own, and also
2001:db8::1 on port 8080, so both are said.

The rest of the shape is refused too, as Scripts/Install/Preflight.js stops
`npm start` on it (#8877), since every pod stops at its start on it with
"Hostname ... is not in valid format" or "Port is not in valid format": a web
address instead of the address alone; brackets around anything but an IPv6
address; two colons and no IPv6 address either way; a port that is not a
number from 1 to 65535, or one with no address before it; and a name that is
not a domain name by the rule the app reads host by (HOST_REGEX in
packages/Common/Types/API/Hostname.ts, which oneuptime.hostProblem holds as
$nameRule). An empty host renders as it always did. tests/host_test.yaml
holds it template by template, and Tests/Ops/HelmHost.test.js renders it with
helm, holds it to npm start's checks host by host, and holds $nameRule to the
app's.
*/}}
{{- define "oneuptime.validateHost" -}}
{{- $problem := include "oneuptime.hostProblem" . -}}
{{- if $problem -}}
{{- fail $problem -}}
{{- end -}}
{{- end -}}

{{/*
What is wrong with host, as the sentence oneuptime.validateHost fails with,
or nothing (see there).
*/}}
{{- define "oneuptime.hostProblem" -}}
{{- $host := trim (toString (default "" .Values.host)) -}}
{{- $nameRule := `^[a-zA-Z0-9_](?:[a-zA-Z0-9_-]{0,61}[a-zA-Z0-9_])?(?:\.[a-zA-Z0-9_](?:[a-zA-Z0-9_-]{0,61}[a-zA-Z0-9_])?)*\.?$` -}}
{{- $inQuotes := "in a values file, in quotes so YAML reads it as text" -}}
{{- $colons := sub (len (splitList ":" $host)) 1 -}}
{{- if not $host -}}
{{- else if regexMatch `://|[/?#\s]` $host -}}
{{- $address := regexReplaceAll `\s+` (regexReplaceAll `(?s)[/?#].*$` (regexReplaceAll `(?s)^.*?://` $host "") "") "" -}}
{{- $readings := list -}}
{{- if not (hasPrefix "[" $address) -}}
{{- $readings = include "oneuptime.hostReadings" $address | fromJsonArray -}}
{{- end -}}
{{- $value := printf "--set host=%s" ($address | default "oneuptime.example.com") -}}
{{- if eq (len $readings) 2 -}}
{{- $value = printf "--set host=%s, or --set host=%s if %s is the port people open it on" (index $readings 0).host (index $readings 1).host (index $readings 1).port -}}
{{- else if $readings -}}
{{- $value = printf "--set host=%s" (index $readings 0).host -}}
{{- end -}}
{{- printf "host is %s. Write the address alone, without http:// or a path: %s. httpProtocol says whether people use http or https." $host $value -}}
{{- else if hasPrefix "[" $host -}}
{{- $inside := regexReplaceAll `^\[([^\]]*)\].*$` $host "${1}" -}}
{{- if not (and (regexMatch `^\[[^\]]*\](?::[^:]*)?$` $host) (include "oneuptime.isIpv6Address" $inside)) -}}
{{- printf "host is %s. Brackets hold an IPv6 address and nothing else, with any port after the closing one, such as [2001:db8::1] or [2001:db8::1]:8080. A domain name or an IPv4 address goes without them." $host -}}
{{- else if not (hasSuffix "]" $host) -}}
{{- $port := regexReplaceAll `^\[[^\]]*\]:` $host "" -}}
{{- if not (include "oneuptime.isPort" $port) -}}
{{- printf "host is %s, but %s. A port is a number from 1 to 65535, such as --set host=[%s]:8080; without one, --set host=[%s]." $host (ternary (printf "%s is not a port" $port) "no port follows its last colon" (ne $port "")) $inside $inside -}}
{{- end -}}
{{- end -}}
{{- else if ge $colons 2 -}}
{{- $readings := include "oneuptime.hostReadings" $host | fromJsonArray -}}
{{- if not $readings -}}
{{- printf "host is %s, which is not an address: a domain name or an IPv4 address has one colon at most, before its port, and an IPv6 address goes in brackets, such as [2001:db8::1]." $host -}}
{{- else if eq (len $readings) 2 -}}
{{- $whole := (index $readings 0).host -}}
{{- $split := index $readings 1 -}}
{{- printf "host is %s, an IPv6 address without brackets, so no browser can open OneUptime at it. Write it in brackets, with any port after them: --set host=%s, or --set host=%s if %s is the port people open it on, and %s, host: \"%s\" or host: \"%s\"." $host $whole $split.host $split.port $inQuotes $whole $split.host -}}
{{- else if (index $readings 0).port -}}
{{- $split := (index $readings 0).host -}}
{{- printf "host is %s, an IPv6 address and a port, without brackets around the address, so no browser can open OneUptime at it. Write the address in brackets, with the port after them: --set host=%s, or %s, host: \"%s\"." $host $split $inQuotes $split -}}
{{- else -}}
{{- printf "host is %s, an IPv6 address without brackets, so no browser can open OneUptime at it. Write it in brackets, with any port after them, such as [2001:db8::1]:8080: --set host=[%s], or %s, host: \"[%s]\"." $host $host $inQuotes $host -}}
{{- end -}}
{{- else -}}
{{- $name := index (splitList ":" $host) 0 -}}
{{- $port := "" -}}
{{- if eq $colons 1 -}}
{{- $port = index (splitList ":" $host) 1 -}}
{{- end -}}
{{- if and (eq $colons 1) (not $name) -}}
{{- printf "host is %s, a port with no address before it. Write the domain name or IP address people open OneUptime at before the colon, such as --set host=oneuptime.example.com:%s." $host (ternary $port "8080" (ne (include "oneuptime.isPort" $port) "")) -}}
{{- else if and (eq $colons 1) (not (include "oneuptime.isPort" $port)) -}}
{{- printf "host is %s, but %s. A port is a number from 1 to 65535, such as --set host=%s:8080; without one, --set host=%s." $host (ternary (printf "%s is not a port" $port) "no port follows its colon" (ne $port "")) $name $name -}}
{{- else if not (regexMatch $nameRule $name) -}}
{{- $what := ternary (printf "host is %s, and %s" $host $name) (printf "host is %s, which" $host) (eq $colons 1) -}}
{{- $strangers := regexFindAll `[^a-zA-Z0-9_.-]` $name -1 | uniq -}}
{{- $parts := splitList "." (trimSuffix "." $name) -}}
{{- $hyphened := "" -}}
{{- $long := "" -}}
{{- range $part := $parts -}}
{{- if and (not $hyphened) (or (hasPrefix "-" $part) (hasSuffix "-" $part)) -}}
{{- $hyphened = $part -}}
{{- end -}}
{{- if and (not $long) (gt (len $part) 63) -}}
{{- $long = $part -}}
{{- end -}}
{{- end -}}
{{- if $strangers -}}
{{- $quoted := list -}}
{{- range $stranger := $strangers -}}
{{- $quoted = append $quoted (printf "\"%s\"" $stranger) -}}
{{- end -}}
{{- $listed := last $quoted -}}
{{- if gt (len $quoted) 1 -}}
{{- $listed = printf "%s and %s" (join ", " (initial $quoted)) (last $quoted) -}}
{{- end -}}
{{- $beyondAscii := ternary " Write a name with letters beyond a to z in the ASCII form DNS writes it in, whose parts with such letters start with xn--." "" (regexMatch `[^\x00-\x7F]` $name) -}}
{{- printf "%s is not a domain name: a domain name has the letters a to z, digits, hyphens and dots only, and %s %s none of them.%s" $what $listed (ternary "is" "are" (eq (len $quoted) 1)) $beyondAscii -}}
{{- else if hasPrefix "." $name -}}
{{- printf "%s is not a domain name: it starts with a dot." $what -}}
{{- else if contains ".." $name -}}
{{- printf "%s is not a domain name: it has two dots in a row." $what -}}
{{- else if $hyphened -}}
{{- printf "%s is not a domain name: no part of a domain name starts or ends with a hyphen, and \"%s\" does." $what $hyphened -}}
{{- else if $long -}}
{{- printf "%s is not a domain name: a part of a domain name between its dots is 63 characters at most, and \"%s\" has %d." $what $long (len $long) -}}
{{- else -}}
{{- printf "%s is not a domain name by the rule the app reads host by." $what -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The ways to write an IPv6 address given without brackets in brackets, as a
JSON list of {host, port}: the whole as the address ({"host": "[2001:db8::1]"});
and, when its last group is a port and the rest is an address, the rest with
that port ({"host": "[2001:db8::1]:8080", "port": "8080"}). Empty when it is
no IPv6 address either way. Preflight.js's bracketedReadingsOf, here.
*/}}
{{- define "oneuptime.hostReadings" -}}
{{- $text := toString . -}}
{{- $readings := list -}}
{{- if include "oneuptime.isIpv6Address" $text -}}
{{- $readings = append $readings (dict "host" (printf "[%s]" $text) "port" "") -}}
{{- end -}}
{{- $groups := splitList ":" $text -}}
{{- $port := last $groups -}}
{{- $address := join ":" (initial $groups) -}}
{{- if and (gt (len $groups) 1) $address (include "oneuptime.isPort" $port) (include "oneuptime.isIpv6Address" $address) -}}
{{- $readings = append $readings (dict "host" (printf "[%s]:%s" $address $port) "port" $port) -}}
{{- end -}}
{{- toJson $readings -}}
{{- end -}}

{{/*
"true" for an IPv6 address as a web address holds one (hex digits, colons and
dots, no zone), or nothing: the rule the app reads host's brackets by as it
starts (isIPv6 in packages/Common/Types/IP/IP.ts, case-insensitive there too),
which Preflight.js holds HOST to. Every text form of RFC 4291, an IPv4 address
at the end included (2001:db8::1:192.0.2.1). Tests/Ops/HelmHost.test.js holds
$ipv6Rule to the app's.
*/}}
{{- define "oneuptime.isIpv6Address" -}}
{{- $text := toString . -}}
{{- $ipv6Rule := `^(?:(?:[0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){1,7}:|(?:[0-9a-fA-F]{1,4}:){1,6}:[0-9a-fA-F]{1,4}|(?:[0-9a-fA-F]{1,4}:){1,5}(?::[0-9a-fA-F]{1,4}){1,2}|(?:[0-9a-fA-F]{1,4}:){1,4}(?::[0-9a-fA-F]{1,4}){1,3}|(?:[0-9a-fA-F]{1,4}:){1,3}(?::[0-9a-fA-F]{1,4}){1,4}|(?:[0-9a-fA-F]{1,4}:){1,2}(?::[0-9a-fA-F]{1,4}){1,5}|[0-9a-fA-F]{1,4}:(?::[0-9a-fA-F]{1,4}){1,6}|:(?:(?::[0-9a-fA-F]{1,4}){1,7}|:)|fe80:(?::[0-9a-fA-F]{0,4}){0,4}%[0-9a-zA-Z]{1,}|(?:(?:[0-9a-fA-F]{1,4}:){6}|::(?:[0-9a-fA-F]{1,4}:){0,5}|[0-9a-fA-F]{1,4}::(?:[0-9a-fA-F]{1,4}:){0,4}|(?:[0-9a-fA-F]{1,4}:){2}:(?:[0-9a-fA-F]{1,4}:){0,3}|(?:[0-9a-fA-F]{1,4}:){3}:(?:[0-9a-fA-F]{1,4}:){0,2}|(?:[0-9a-fA-F]{1,4}:){4}:(?:[0-9a-fA-F]{1,4}:)?|(?:[0-9a-fA-F]{1,4}:){5}:)(?:(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9]))$` -}}
{{- if and (regexMatch `^[0-9A-Fa-f:.]+$` $text) (regexMatch (printf "(?i)%s" $ipv6Rule) $text) -}}true{{- end -}}
{{- end -}}

{{/*
"true" for a port, a number from 1 to 65535 in digits only, or nothing.
*/}}
{{- define "oneuptime.isPort" -}}
{{- $text := toString . -}}
{{- if and (regexMatch `^[0-9]{1,5}$` $text) (ge (atoi $text) 1) (le (atoi $text) 65535) -}}true{{- end -}}
{{- end -}}

{{/*
The name the bundled Altinity operator chart gives its resources (its own
"altinity-clickhouse-operator.fullname"), worked out from its values: the
operator reads its credentials Secret by that name (its config.yaml's
clickhouse.access.secret.name), and this chart renders that Secret.
*/}}
{{- define "oneuptime.altinityOperator.fullname" -}}
{{- $values := index .Values "altinity-clickhouse-operator" | default dict -}}
{{- if $values.fullnameOverride -}}
{{- $values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default "altinity-clickhouse-operator" $values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The namespace the bundled Altinity operator runs in, as its chart decides it.
*/}}
{{- define "oneuptime.altinityOperator.namespace" -}}
{{- $values := index .Values "altinity-clickhouse-operator" | default dict -}}
{{- $values.namespaceOverride | default .Release.Namespace -}}
{{- end -}}

{{/*
The password of the operator's own ClickHouse user as values or the cluster
already hold it: the one set in values, else the one its Secret stores, else
nothing - and the Secret's template then makes a random one.
*/}}
{{- define "oneuptime.altinityOperator.password" -}}
{{- $values := index .Values "altinity-clickhouse-operator" | default dict -}}
{{- $secret := $values.secret | default dict -}}
{{- if $secret.password -}}
{{- $secret.password -}}
{{- else -}}
{{- $stored := ((lookup "v1" "Secret" (include "oneuptime.altinityOperator.namespace" .) (include "oneuptime.altinityOperator.fullname" .)).data) | default dict -}}
{{- if (index $stored "password") -}}
{{- index $stored "password" | b64dec -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The password the bundled Altinity operator's chart ships to every
installation. A value of the installation's own replaces it (secrets.yaml);
NOTES.txt says so to an installation that still runs with it.
*/}}
{{- define "oneuptime.altinityOperator.shippedPassword" -}}
clickhouse_operator_password
{{- end -}}

{{/*
The effective settings for the cache/queue tier, which runs Valkey.

These lived under `redis:` and `externalRedis:` until 13.0.0. Both old keys are
still honoured -- a values.yaml written against any earlier chart has to keep
working with no edits -- so every template reads through these helpers instead of
touching `.Values.valkey` directly.

Precedence is "whatever you actually wrote wins": the chart ships its defaults
under `valkey:` and ships `redis:` EMPTY, so anything present in `.Values.redis`
can only have come from the user and is layered on top. The consequence, for the
one person who sets both names for the same setting, is that the legacy name
wins; NOTES.txt tells them to drop it.

Usage:
{{- $valkey := include "oneuptime.valkey" . | fromYaml }}
*/}}
{{- define "oneuptime.valkey" -}}
{{- mergeOverwrite (deepCopy (.Values.valkey | default dict)) (.Values.redis | default dict) | toYaml -}}
{{- end -}}

{{/*
The dedicated queue Valkey's settings (valkey.queue): the cache Valkey's
(image, probes, security contexts, service port, resources unless set) with
valkey.queue's own on top, and none of what belongs to the cache alone - its
memory cap, its auth and its legacy Service name. Rendered by the same
templates as the cache Valkey (valkey-configmap.yaml, valkey-service.yaml,
valkey-statefulset.yaml) under <release>-valkey-queue.

Usage:
{{- $queueValkey := include "oneuptime.valkeyQueue" . | fromYaml }}
*/}}
{{- define "oneuptime.valkeyQueue" -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- $queue := deepCopy ($valkey.queue | default dict) -}}
{{- $base := omit (deepCopy $valkey) "queue" "enabled" "maxmemory" "maxmemoryPercentOfMemoryLimit" "legacyServiceAlias" "auth" "commonConfiguration" -}}
{{- $_ := set $base "auth" (dict "password" "" "existingSecret" (dict "name" "" "passwordKey" "")) -}}
{{- $merged := mergeOverwrite $base $queue -}}
{{- /*
  Unset: on for a new install under a scale profile from medium up, and kept
  on for an install that already runs it. An existing install moves its queues
  only when valkey.queue.enabled says so.
*/ -}}
{{- if or (kindIs "invalid" $queue.enabled) (eq (toString $queue.enabled) "") -}}
{{- /*
  highAvailability does the same, beside the chart's own cache Valkey and
  with no queue Valkey of yours (oneuptime.highAvailability.auto).
*/ -}}
{{- $externalQueue := ((include "oneuptime.externalValkey" . | fromYaml).queue) | default dict -}}
{{- $auto := false -}}
{{- if and .Values.highAvailability $valkey.enabled (not $externalQueue.host) (not (($externalQueue.sentinel).enabled)) -}}
{{- $auto = (include "oneuptime.highAvailability.auto" . | fromYaml).queue -}}
{{- end -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if $cfg.queueValkey -}}
{{- if or .Release.IsInstall (lookup "apps/v1" "StatefulSet" .Release.Namespace (printf "%s-valkey-queue" .Release.Name)) -}}
{{- $auto = true -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $_ := set $merged "enabled" $auto -}}
{{- end -}}
{{- $merged | toYaml -}}
{{- end -}}

{{/*
Same, for the external (bring-your-own) cache. Any Redis-protocol server is
valid there, real Redis included -- only the values key changed name.

Usage:
{{- $externalValkey := include "oneuptime.externalValkey" . | fromYaml }}
*/}}
{{- define "oneuptime.externalValkey" -}}
{{- mergeOverwrite (deepCopy (.Values.externalValkey | default dict)) (.Values.externalRedis | default dict) | toYaml -}}
{{- end -}}

{{/*
The Service port for the in-cluster cache. `master.service.ports.valkey` is the
current key and `ports.redis` is the legacy one, and this is the ONE setting
where the two names differ, so the map merge cannot resolve it: it keeps both
sub-keys, and the chart's own `valkey: "6379"` default would beat a legacy
`redis: "6380"` override. Reading the legacy key first is what stops that, and
it matches the precedence rule above -- if you wrote it, it wins.

Usage:
{{- include "oneuptime.valkey.port" . }}
*/}}
{{- define "oneuptime.valkey.port" -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- $ports := (($valkey.master).service).ports | default dict -}}
{{- $ports.redis | default $ports.valkey | default "6379" -}}
{{- end -}}

{{/*
Convert a Kubernetes memory quantity (e.g. "3Gi", "512Mi", "2G", "1500M") to a
plain byte count. Used to derive the cache's `maxmemory` from its container memory
limit so the two never drift apart. Unsuffixed input is treated as bytes.
*/}}
{{- define "oneuptime.memoryToBytes" -}}
{{- $q := . | toString -}}
{{- if hasSuffix "Ti" $q -}}{{ trimSuffix "Ti" $q | float64 | mulf 1099511627776 | int64 }}
{{- else if hasSuffix "Gi" $q -}}{{ trimSuffix "Gi" $q | float64 | mulf 1073741824 | int64 }}
{{- else if hasSuffix "Mi" $q -}}{{ trimSuffix "Mi" $q | float64 | mulf 1048576 | int64 }}
{{- else if hasSuffix "Ki" $q -}}{{ trimSuffix "Ki" $q | float64 | mulf 1024 | int64 }}
{{- else if hasSuffix "T" $q -}}{{ trimSuffix "T" $q | float64 | mulf 1000000000000 | int64 }}
{{- else if hasSuffix "G" $q -}}{{ trimSuffix "G" $q | float64 | mulf 1000000000 | int64 }}
{{- else if hasSuffix "M" $q -}}{{ trimSuffix "M" $q | float64 | mulf 1000000 | int64 }}
{{- else if hasSuffix "k" $q -}}{{ trimSuffix "k" $q | float64 | mulf 1000 | int64 }}
{{- else -}}{{ $q | float64 | int64 }}{{- end -}}
{{- end -}}

{{/*
Convert a Kubernetes CPU quantity ("250m", "0.5", "2") to millicores.
*/}}
{{- define "oneuptime.cpuToMillicores" -}}
{{- $q := . | toString -}}
{{- if hasSuffix "m" $q -}}{{ trimSuffix "m" $q | float64 | int64 }}
{{- else -}}{{ $q | float64 | mulf 1000 | int64 }}{{- end -}}
{{- end -}}

{{/*
The bundled Valkey's container resources: `valkey.master.resources`, with the
one repair a shipped request AND a shipped limit make necessary. The API server
refuses a request above its limit, and Helm merges what an install sets into
the chart's defaults key by key, so an install that set only one side of a pair
could otherwise get a pod spec that fails its next upgrade:

  - memory: a request above the limit lifts the limit to the request. The way
    there is an install that reserved more for its cache than the limit the
    chart ships; its cap is then what it reserved, never less.
  - cpu: a request above the limit comes down to the limit. The chart ships no
    CPU limit, so the way there is an install that set one below the request
    the chart ships.

Usage:
{{- $resources := include "oneuptime.valkey.resources" . | fromYaml }}
*/}}
{{- define "oneuptime.valkey.resources" -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- $rawResources := (($valkey).master).resources -}}
{{- if not $rawResources -}}
{{- else -}}
{{- $resources := deepCopy $rawResources -}}
{{- $requests := $resources.requests | default dict -}}
{{- $limits := $resources.limits | default dict -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- $scaleCfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- $scaleValkey := (($scaleCfg.resources).valkey) | default dict -}}
{{- if and (hasKey $requests "cpu") (eq (toString $requests.cpu) "250m") (($scaleValkey.requests).cpu) -}}
{{- $_ := set $requests "cpu" $scaleValkey.requests.cpu -}}
{{- end -}}
{{- if and (hasKey $requests "memory") (eq (toString $requests.memory) "512Mi") (($scaleValkey.requests).memory) -}}
{{- $_ := set $requests "memory" $scaleValkey.requests.memory -}}
{{- end -}}
{{- if and (hasKey $limits "memory") (eq (toString $limits.memory) "4Gi") (($scaleValkey.limits).memory) -}}
{{- $_ := set $limits "memory" $scaleValkey.limits.memory -}}
{{- end -}}
{{- if $requests -}}{{- $_ := set $resources "requests" $requests -}}{{- end -}}
{{- if $limits -}}{{- $_ := set $resources "limits" $limits -}}{{- end -}}
{{- end -}}
{{- range $side, $quantities := (dict "requests" $requests "limits" $limits) -}}
{{- if and $quantities.memory (le (include "oneuptime.memoryToBytes" $quantities.memory | int64) 0) -}}
{{- fail (printf "valkey.master.resources.%s.memory is %q, which is not a memory quantity. Use one such as \"512Mi\" or \"4Gi\"." $side (toString $quantities.memory)) -}}
{{- end -}}
{{- end -}}
{{- if and $requests.memory $limits.memory -}}
{{- if gt (include "oneuptime.memoryToBytes" $requests.memory | int64) (include "oneuptime.memoryToBytes" $limits.memory | int64) -}}
{{- $_ := set $limits "memory" $requests.memory -}}
{{- end -}}
{{- end -}}
{{- if and $requests.cpu $limits.cpu -}}
{{- if gt (include "oneuptime.cpuToMillicores" $requests.cpu | int64) (include "oneuptime.cpuToMillicores" $limits.cpu | int64) -}}
{{- $_ := set $requests "cpu" $limits.cpu -}}
{{- end -}}
{{- end -}}
{{- if $resources -}}
{{- toYaml $resources -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Effective Valkey I/O thread count: explicit valkey.ioThreads wins, otherwise
the active scale profile's recommendation (empty / 0 = single-threaded default).
*/}}
{{- define "oneuptime.valkey.ioThreads" -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- if and (not (kindIs "invalid" $valkey.ioThreads)) (ne (toString $valkey.ioThreads) "") -}}
{{- int $valkey.ioThreads -}}
{{- else -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- $scaleCfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if gt (int ($scaleCfg.valkeyIoThreads | default 0)) 1 -}}
{{- int $scaleCfg.valkeyIoThreads -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
=============================================================================
One-flag sizing profiles (`scale: "" | small | medium | large | petabyte`),
each defined in templates/_scale-profiles.tpl, which oneuptime.scale.config
reads. `scale: auto` runs the one the chart chose from the cluster's nodes
(templates/_scale.tpl).

Empty ("") preserves every stock chart default unchanged. Setting `scale:`
derives coherent replicas, tier splitting (worker, telemetryWriter, ingest),
PgBouncer pool math, PostgreSQL memory parameters, ClickHouse mark caches,
PodDisruptionBudgets, and HPA defaults — while ANY explicit override set by
the operator in values.yaml or --set always wins.
=============================================================================
*/}}
{{- define "oneuptime.scale" -}}
{{- $scale := trim (toString (default "" (.Values).scale)) | lower -}}
{{- /* auto: the profile the chart chose from the nodes (templates/_scale.tpl, #12916). */ -}}
{{- if eq $scale "auto" -}}
{{- $scale = (include "oneuptime.scale.auto" . | fromYaml).profile -}}
{{- end -}}
{{- if and $scale (not (has $scale (list "small" "medium" "large" "petabyte"))) -}}
{{- fail (printf "scale is %q, which is not a supported sizing profile. Use \"\" (default), \"small\", \"medium\", \"large\", \"petabyte\", or \"auto\"." $scale) -}}
{{- end -}}
{{- $scale -}}
{{- end -}}

{{- define "oneuptime.scale.config" -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- include (printf "oneuptime.scale.profile.%s" $scale) . -}}
{{- else -}}
{}
{{- end -}}
{{- end -}}

{{- define "oneuptime.worker.enabled" -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if (.Values.worker).enabled -}}
true
{{- else if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if $cfg.workerEnabled -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Whether the critical workers run (#12914): "true" or empty.
criticalWorker.enabled decides when it is set; left unset, the scale profile
does (medium and up run them).
*/}}
{{- define "oneuptime.criticalWorker.enabled" -}}
{{- $flag := ((.Values).criticalWorker | default dict).enabled -}}
{{- if not (or (kindIs "invalid" $flag) (eq (toString $flag) "")) -}}
{{- if $flag -}}true{{- end -}}
{{- else -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if $cfg.criticalWorkerEnabled -}}true{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.telemetryWriter.enabled" -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if (.Values.telemetryWriter).enabled -}}
true
{{- else if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if $cfg.telemetryWriterEnabled -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.ingest.enabled" -}}
{{- $ingest := .Values.ingest | default dict -}}
{{- if kindIs "bool" $ingest.enabled -}}
{{- if $ingest.enabled -}}true{{- end -}}
{{- else -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if $cfg.ingestEnabled -}}true{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.pgbouncer.enabled" -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if (.Values.pgbouncer).enabled -}}
true
{{- else if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if $cfg.pgbouncerEnabled -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Effective replica count for a service, combining explicit per-service
replicaCount, deployment.replicaCount, and the active `scale:` profile.
Explicit user overrides always win over `scale:`.
*/}}
{{- define "oneuptime.effectiveReplicaCount" -}}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- $configured := .Configured -}}
{{- $hasConfigured := not (kindIs "invalid" $configured) -}}
{{- $fallback := .Fallback -}}
{{- $hasFallback := not (kindIs "invalid" $fallback) -}}
{{- if not $scale -}}
{{- if $hasConfigured -}}
{{- int $configured -}}
{{- else if $hasFallback -}}
{{- int $fallback -}}
{{- else -}}
1
{{- end -}}
{{- else -}}
{{- $cfg := include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}
{{- $stock := int (.StockDefault | default 1) -}}
{{- $scaleVal := index ($cfg.replicas | default dict) .Service -}}
{{- if and $hasConfigured (ne (int $configured) $stock) -}}
{{- int $configured -}}
{{- else if and $hasFallback (ne (int $fallback) 1) -}}
{{- int $fallback -}}
{{- else if not (kindIs "invalid" $scaleVal) -}}
{{- int $scaleVal -}}
{{- else if $hasConfigured -}}
{{- int $configured -}}
{{- else -}}
1
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The requests and memory limits a service gets with no `scale:` profile and
nothing set in its own `resources` (#12133). Without them every pod was
BestEffort: scheduled with nothing reserved, evicted first under node memory
pressure, invisible to the cluster autoscaler and to a CPU HPA, and each
Node.js heap sized to 8096 MB whatever the node had (the images size the heap
to three quarters of the memory limit, 256 to 8096 MB).

  - Node.js services get a request and a memory limit, and no CPU limit: a
    CPU limit throttles the one thread that serves every request. The limits
    are mostly the medium profile's, generous since they are new to every
    install that upgrades: app 4Gi (782 MiB at rest and 849 MiB with 100
    monitors, measured in Docker Compose, which runs the same all-in-one
    app), probe 4Gi (two synthetic checks of up to 1.5 GiB at a time,
    #12132). nginx gets 2Gi, not the profile's 1Gi: without a CPU limit it
    starts a worker per core of its node (304 MiB measured on 4 cores, about
    510 MiB on 32), so 1Gi would hold a node of about 100 cores, and 2Gi one
    of about 240.
  - PostgreSQL and ClickHouse get requests only. A memory limit new to a
    running database is an outage when it is too low: a killed Postgres
    backend restarts every connection, and ClickHouse would cap itself at 80%
    of the limit instead of the node's memory. Set limits.memory to bound
    them; Postgres then derives shared_buffers from it.
  - Valkey and Home keep the defaults in values.yaml.
  - ClamAV and the test server, which run only once turned on (#12530), get
    a request and a memory limit. clamd holds its signatures in memory: 952
    MiB measured with clamav/clamav:1.4's 3.6 million, and 1.9 GiB for the
    13 seconds it takes to reload them, as it does after each update, with
    the old ones still scanning. So it requests 1536Mi, room for the
    signatures to grow, and its 4Gi holds a reload of twice today's. The
    test server is a Node.js test fixture: 50 MiB at rest and 86 MiB after
    2,000 requests, in a 1Gi limit, a 768 MB heap.

`scale:` profiles and anything set in a service's resources replace these
whole, but for a service no profile sizes: ClamAV and the test server keep
these under a profile too. tests/stock-resources_test.yaml and
Tests/Ops/HelmStockResources.test.js check them.
*/}}
{{- define "oneuptime.stockResources" -}}
nginx:
  requests:
    cpu: 100m
    memory: 128Mi
  limits:
    memory: 2Gi
app:
  requests:
    cpu: 500m
    memory: 1Gi
  limits:
    memory: 4Gi
worker:
  requests:
    cpu: 250m
    memory: 512Mi
  limits:
    memory: 3Gi
criticalWorker:
  requests:
    cpu: 250m
    memory: 512Mi
  limits:
    memory: 3Gi
telemetryWriter:
  requests:
    cpu: 250m
    memory: 512Mi
  limits:
    memory: 3Gi
ingest:
  requests:
    cpu: 250m
    memory: 512Mi
  limits:
    memory: 3Gi
probe:
  requests:
    cpu: 100m
    memory: 256Mi
  limits:
    memory: 4Gi
globalRunner:
  requests:
    cpu: 100m
    memory: 256Mi
  limits:
    memory: 1Gi
migrate:
  requests:
    cpu: 250m
    memory: 512Mi
  limits:
    memory: 2Gi
pgbouncer:
  requests:
    cpu: 100m
    memory: 128Mi
  limits:
    memory: 512Mi
postgresql:
  requests:
    cpu: 250m
    memory: 512Mi
clickhouse:
  requests:
    cpu: 500m
    memory: 1Gi
clamav:
  requests:
    cpu: 100m
    memory: 1536Mi
  limits:
    memory: 4Gi
sipVoiceGateway:
  requests:
    cpu: 100m
    memory: 128Mi
  limits:
    memory: 512Mi
testServer:
  requests:
    cpu: 50m
    memory: 128Mi
  limits:
    memory: 1Gi
{{- end -}}

{{/*
Effective container resources for a service. When `scale:` is active, supplies
the profile's requests/limits unless the operator overrode them (merging
partial user overrides on top of the profile and keeping request <= limit);
for a service the profile does not size, oneuptime.stockResources take the
profile's place. Without a profile, what the service's resources set, or,
when they set nothing, oneuptime.stockResources.
*/}}
{{- define "oneuptime.effectiveResources" -}}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- $configured := .Configured | default dict -}}
{{- if not $scale -}}
{{- if $configured -}}
{{- toYaml $configured -}}
{{- else -}}
{{- $stock := index (include "oneuptime.stockResources" . | fromYaml) (toString .Service) | default dict -}}
{{- if $stock -}}
{{- toYaml $stock -}}
{{- end -}}
{{- end -}}
{{- else -}}
{{- $cfg := include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}
{{- $scaleRes := index ($cfg.resources | default dict) .Service | default (index (include "oneuptime.stockResources" . | fromYaml) (toString .Service)) | default dict -}}
{{- $isStock := empty $configured -}}
{{- if and (not $isStock) .StockDefault -}}
{{- if eq (toJson $configured) (toJson .StockDefault) -}}
{{- $isStock = true -}}
{{- end -}}
{{- end -}}
{{- $effective := dict -}}
{{- if $isStock -}}
{{- $effective = deepCopy $scaleRes -}}
{{- else -}}
{{- $effective = mergeOverwrite (deepCopy $scaleRes) (deepCopy $configured) -}}
{{- end -}}
{{- $requests := $effective.requests | default dict -}}
{{- $limits := $effective.limits | default dict -}}
{{- if and $requests.memory $limits.memory -}}
{{- $reqMem := include "oneuptime.memoryToBytes" $requests.memory | int64 -}}
{{- $limMem := include "oneuptime.memoryToBytes" $limits.memory | int64 -}}
{{- if and (gt $reqMem 0) (gt $limMem 0) (gt $reqMem $limMem) -}}
{{- $_ := set $limits "memory" $requests.memory -}}
{{- end -}}
{{- end -}}
{{- if and $requests.cpu $limits.cpu -}}
{{- $reqCpu := include "oneuptime.cpuToMillicores" $requests.cpu | int64 -}}
{{- $limCpu := include "oneuptime.cpuToMillicores" $limits.cpu | int64 -}}
{{- if and (gt $reqCpu 0) (gt $limCpu 0) (gt $reqCpu $limCpu) -}}
{{- $_ := set $requests "cpu" $limits.cpu -}}
{{- end -}}
{{- end -}}
{{- if $effective -}}
{{- toYaml $effective -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.effectivePersistenceSize" -}}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- if and $scale (eq (toString .Configured) (toString .StockDefault)) -}}
{{- $cfg := include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}
{{- index ($cfg.persistence | default dict) .Service | default .Configured -}}
{{- else -}}
{{- .Configured -}}
{{- end -}}
{{- end -}}

{{/*
The data volumes of the chart's own StatefulSets that this render creates, as
YAML: volumes, a list of statefulSet, service, configured, stockDefault,
sizeKey, replicas (the pods the StatefulSet runs, each with a claim of its
own: one for the databases) and instead. Read by oneuptime.persistence.state,
templates/storage-grow.yaml, oneuptime.storageSync.plan and NOTES.txt.

ClickHouse Keeper's and vLLM's are here too (#13033): their StatefulSets keep
the data volume template they were created with like the databases', so
changing global.storageClass or their size no longer fails the upgrade.

instead is what the grow hooks (templates/storage-grow.yaml,
templates/storage-sync-job.yaml) offer, besides setting the size back, when
a claim's storage class cannot grow it: the doc that moves that volume's
data to a bigger one, or empty where no doc does. Each volume names its own;
the hooks named Postgres.md and Clickhouse.md for every claim before.
*/}}
{{- define "oneuptime.persistence.volumes" -}}
{{- $volumes := list -}}
{{- if include "oneuptime.postgres.standalone" . -}}
{{- $volumes = append $volumes (dict "service" "postgresql" "statefulSet" (printf "%s-postgresql" .Release.Name) "configured" (toString .Values.postgresql.primary.persistence.size) "stockDefault" "25Gi" "sizeKey" "postgresql.primary.persistence.size" "instead" "copy the data to a bigger volume (HelmChart/Docs/Postgres.md)") -}}
{{- end -}}
{{- if include "oneuptime.clickhouse.standalone" . -}}
{{- $volumes = append $volumes (dict "service" "clickhouse" "statefulSet" (printf "%s-clickhouse-shard0" .Release.Name) "configured" (toString .Values.clickhouse.persistence.size) "stockDefault" "25Gi" "sizeKey" "clickhouse.persistence.size" "instead" "copy the data to a bigger volume (HelmChart/Docs/Clickhouse.md)") -}}
{{- end -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- if and $valkey.enabled $valkey.master.persistence.enabled -}}
{{- $volumes = append $volumes (dict "service" "valkey" "statefulSet" (printf "%s-valkey" .Release.Name) "configured" (toString $valkey.master.persistence.size) "stockDefault" "8Gi" "sizeKey" "valkey.master.persistence.size" "instead" "") -}}
{{- end -}}
{{- $queueValkey := include "oneuptime.valkeyQueue" . | fromYaml -}}
{{- if and $queueValkey.enabled (($queueValkey.master).persistence).enabled -}}
{{- $volumes = append $volumes (dict "service" "valkey-queue" "statefulSet" (printf "%s-valkey-queue" .Release.Name) "configured" (toString $queueValkey.master.persistence.size) "stockDefault" "8Gi" "sizeKey" "valkey.queue.master.persistence.size" "instead" "") -}}
{{- end -}}
{{- /* As templates/clickhouse-keeper.yaml renders it: with the Altinity operator, and no ZooKeeper of your own. */ -}}
{{- $altinity := .Values.clickhouseOperator.altinity -}}
{{- $keeper := $altinity.keeper -}}
{{- if and (include "oneuptime.altinity.on" .) $keeper.enabled (not ($altinity.zookeeper.nodes | default list)) -}}
{{- $volumes = append $volumes (dict "service" "clickhouse-keeper" "statefulSet" (printf "%s-clickhouse-keeper" .Release.Name) "configured" (toString ($keeper.persistence.size | default "10Gi")) "stockDefault" "10Gi" "sizeKey" "clickhouseOperator.altinity.keeper.persistence.size" "replicas" (int ($keeper.replicas | default 3)) "instead" "") -}}
{{- end -}}
{{- if and .Values.vllm.enabled .Values.vllm.persistence.enabled -}}
{{- $volumes = append $volumes (dict "service" "vllm" "statefulSet" (printf "%s-vllm" .Release.Name) "configured" (toString .Values.vllm.persistence.size) "stockDefault" "50Gi" "sizeKey" "vllm.persistence.size" "replicas" (int .Values.vllm.replicaCount) "instead" "move the model cache to a bigger volume, where the model downloads again (HelmChart/Docs/Vllm.md)") -}}
{{- end -}}
{{- toYaml (dict "volumes" $volumes) -}}
{{- end -}}

{{/*
One data volume of the chart's StatefulSets: the size its volume template
carries, and which of its existing claims have to grow. Usage:
  include "oneuptime.persistence.state" (dict "Root" $ "Service" "clickhouse") | fromYaml
Returns render (the size to put in the volume template), desired (what the
values ask for), live (the size in the live StatefulSet's template, empty on a
new install), grow (claims to grow to desired), held (a scale profile's size
the existing volume stays below) and shrink (an explicit size below the live
one, which a volume cannot follow).

A StatefulSet's volumeClaimTemplates cannot change once it exists: an upgrade
that changed one failed with "updates to statefulset spec ... are forbidden",
and the profiles change sizes (small takes ClickHouse from 25Gi to 50Gi). So a
live StatefulSet keeps the size it was created with in its template, and an
explicitly set bigger size grows its existing claims in place instead
(templates/storage-grow.yaml), which a claim allows when its storage class
does. A profile's size alone does not grow a volume that exists - a bigger disk
costs money and cannot be undone - so it applies to new volumes, and NOTES.txt
says which setting grows the existing one. lookup returns nothing under
`helm template`, so that renders what the values ask for; under gitops:
argocd, templates/storage-sync-job.yaml then grows the claims and has the sync
make the StatefulSet again, in the cluster (#12861).
*/}}
{{- define "oneuptime.persistence.state" -}}
{{- $root := .Root -}}
{{- $volume := dict -}}
{{- range ((include "oneuptime.persistence.volumes" $root | fromYaml).volumes) -}}
{{- if eq .service $.Service -}}
{{- $volume = . -}}
{{- end -}}
{{- end -}}
{{- $desired := include "oneuptime.effectivePersistenceSize" (dict "Values" $root.Values "Service" $volume.service "Configured" $volume.configured "StockDefault" $volume.stockDefault) -}}
{{- $live := "" -}}
{{- if $volume.statefulSet -}}
{{- $statefulSet := lookup "apps/v1" "StatefulSet" $root.Release.Namespace $volume.statefulSet -}}
{{- range (dig "spec" "volumeClaimTemplates" list $statefulSet) -}}
{{- if eq (dig "metadata" "name" "" .) "data" -}}
{{- $live = toString (dig "spec" "resources" "requests" "storage" "" .) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $state := dict "render" $desired "desired" $desired "live" $live "grow" list "held" "" "shrink" "" -}}
{{- if $live -}}
{{- $_ := set $state "render" $live -}}
{{- $liveBytes := include "oneuptime.memoryToBytes" $live | int64 -}}
{{- $desiredBytes := include "oneuptime.memoryToBytes" $desired | int64 -}}
{{- $explicit := ne (toString $volume.configured) (toString $volume.stockDefault) -}}
{{- if and (gt $desiredBytes $liveBytes) $explicit -}}
{{- $grow := list -}}
{{- range ((lookup "v1" "PersistentVolumeClaim" $root.Release.Namespace "").items | default list) -}}
{{- $claim := dig "metadata" "name" "" . -}}
{{- $size := toString (dig "spec" "resources" "requests" "storage" "" .) -}}
{{- if and (regexMatch (printf "^data-%s-[0-9]+$" $volume.statefulSet) $claim) $size -}}
{{- if lt (include "oneuptime.memoryToBytes" $size | int64) $desiredBytes -}}
{{- $grow = append $grow $claim -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $_ := set $state "grow" $grow -}}
{{- else if gt $desiredBytes $liveBytes -}}
{{- $_ := set $state "held" $desired -}}
{{- else if and (lt $desiredBytes $liveBytes) $explicit -}}
{{- $_ := set $state "shrink" $desired -}}
{{- end -}}
{{- end -}}
{{- toYaml $state -}}
{{- end -}}

{{/*
The CloudNativePG cluster's instances: postgresOperator.cnpg.instances, or,
left at its stock 1 under a scale profile, the profile's (from medium up, a
primary and two standbys), and with highAvailability at least that. Adding
standbys copies the data to them online, so this applies to an existing
cluster too.
*/}}
{{- define "oneuptime.cnpg.instances" -}}
{{- $configured := int (.Values.postgresOperator.cnpg.instances | default 1) -}}
{{- $stock := eq $configured 1 -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if and $scale $stock -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- $configured = int (($cfg.operators).cnpgInstances | default 1) -}}
{{- end -}}
{{- if and .Values.highAvailability $stock (lt $configured 3) -}}
{{- $configured = 3 -}}
{{- end -}}
{{- $configured -}}
{{- end -}}

{{/*
The Altinity ClickHouse cluster's replicas per shard:
clickhouseOperator.altinity.cluster.replicasCount, or, left at its stock 1
under a scale profile, the profile's (2 from medium up), and with
highAvailability at least 2. A new replica fetches its shard's data from the
others, so this applies to an existing installation too.
*/}}
{{- define "oneuptime.altinity.replicas" -}}
{{- $configured := int (.Values.clickhouseOperator.altinity.cluster.replicasCount | default 1) -}}
{{- $stock := eq $configured 1 -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if and $scale $stock -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- $configured = int (($cfg.operators).altinityReplicas | default 1) -}}
{{- end -}}
{{- if and .Values.highAvailability $stock (lt $configured 2) -}}
{{- $configured = 2 -}}
{{- end -}}
{{- $configured -}}
{{- end -}}

{{/*
The Altinity ClickHouse cluster's shards: clickhouseOperator.altinity.cluster.shardsCount
when set above 1. Left at 1, an existing installation keeps the shards it has,
and a new one under a scale profile gets the profile's (2 for large, 4 for
petabyte). Shards are planned up front because the data does not move: a shard
added later starts empty and takes only new rows, and taking one away loses
what it holds (HelmChart/Docs/IncreaseClickhouseShards.md).
*/}}
{{- define "oneuptime.altinity.shards" -}}
{{- $configured := int (.Values.clickhouseOperator.altinity.cluster.shardsCount | default 1) -}}
{{- if ne $configured 1 -}}
{{- $configured -}}
{{- else -}}
{{- $live := 0 -}}
{{- if .Capabilities.APIVersions.Has "clickhouse.altinity.com/v1" -}}
{{- $installation := lookup "clickhouse.altinity.com/v1" "ClickHouseInstallation" .Release.Namespace (printf "%s-clickhouse-altinity" .Release.Name) -}}
{{- range (dig "spec" "configuration" "clusters" list $installation) -}}
{{- $live = int (dig "layout" "shardsCount" 1 .) -}}
{{- end -}}
{{- end -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if gt $live 0 -}}
{{- $live -}}
{{- else if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- int (($cfg.operators).altinityShards | default 1) -}}
{{- else -}}
1
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Whether a tier runs under KEDA: "true" or empty. <tier>.keda.enabled decides
when it is set. Left unset, the queue-driven tiers a scale profile runs -
worker, criticalWorker, telemetryWriter and ingest - go on KEDA once
keda.enabled is on, so
`scale` plus `keda.enabled: true` puts the whole profile under KEDA. The
callers still require keda.enabled itself (the global flag gates every
ScaledObject).
Usage: include "oneuptime.keda.tierEnabled" (dict "Values" .Values "Tier" "worker")
*/}}
{{- define "oneuptime.keda.tierEnabled" -}}
{{- $V := .Values -}}
{{- $flag := ((index $V .Tier | default dict).keda | default dict).enabled -}}
{{- if not (or (kindIs "invalid" $flag) (eq (toString $flag) "")) -}}
{{- if $flag -}}true{{- end -}}
{{- else if $V.keda.enabled -}}
{{- $scale := include "oneuptime.scale" (dict "Values" $V) -}}
{{- if and $scale (has .Tier (list "worker" "criticalWorker" "telemetryWriter" "ingest")) -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.deployment.databaseMaxOpenConnections" -}}
{{- $val := .ServiceOverride | default (.Values.deployment).databaseMaxOpenConnections -}}
{{- if $val -}}
{{- $val -}}
{{- else -}}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}
{{- $cfg.databaseMaxOpenConnections -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.pgbouncer.effectiveDefaultPoolSize" -}}
{{- $configured := int .Values.pgbouncer.defaultPoolSize -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if and $scale (eq $configured 400) -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- int (($cfg.pgbouncer).defaultPoolSize | default $configured) -}}
{{- else -}}
{{- $configured -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.pgbouncer.effectiveMaxDbConnections" -}}
{{- $configured := int .Values.pgbouncer.maxDbConnections -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if and $scale (eq $configured 450) -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- int (($cfg.pgbouncer).maxDbConnections | default $configured) -}}
{{- else -}}
{{- $configured -}}
{{- end -}}
{{- end -}}

{{/*
Format a MiB count cleanly for postgresql.conf (whole GiB -> "XGB", else "XMB").
*/}}
{{- define "oneuptime.formatPostgresMemoryMb" -}}
{{- $mb := int64 . -}}
{{- if and (ge $mb 1024) (eq (mod $mb 1024) 0) -}}
{{- printf "%dGB" (div $mb 1024) -}}
{{- else -}}
{{- printf "%dMB" $mb -}}
{{- end -}}
{{- end -}}

{{/*
Derive PostgreSQL shared_buffers (25% RAM), effective_cache_size (60% RAM), and
/dev/shm sizeLimit (>= 1.25x shared_buffers) from a container memory limit.
*/}}
{{- define "oneuptime.postgres.derivedMemoryParams" -}}
{{- $bytes := include "oneuptime.memoryToBytes" . | int64 -}}
{{- if gt $bytes 0 -}}
{{- $memMb := div $bytes 1048576 -}}
{{- $sbMb := div (mul $memMb 25) 100 -}}
{{- if lt $sbMb 256 -}}{{- $sbMb = 256 -}}{{- end -}}
{{- $ecsMb := div (mul $memMb 60) 100 -}}
{{- if lt $ecsMb 512 -}}{{- $ecsMb = 512 -}}{{- end -}}
{{- $shmMb := div (mul $sbMb 125) 100 -}}
{{- $shmGi := div (add $shmMb 1023) 1024 -}}
{{- if lt $shmGi 1 -}}{{- $shmGi = 1 -}}{{- end }}
shared_buffers: {{ include "oneuptime.formatPostgresMemoryMb" $sbMb | quote }}
effective_cache_size: {{ include "oneuptime.formatPostgresMemoryMb" $ecsMb | quote }}
shm_size_limit: {{ printf "%dGi" $shmGi | quote }}
{{- end -}}
{{- end -}}

{{/*
Effective postgresql.conf for the built-in StatefulSet. When a container memory
limit is in effect (explicitly or via `scale:`) and the stock defaults for
shared_buffers / effective_cache_size / max_connections have not been replaced
by a custom postgresql.primary.configuration, substitutes memory-derived values.
*/}}
{{- define "oneuptime.postgresql.configuration" -}}
{{- $conf := .Values.postgresql.primary.configuration -}}
{{- $effRes := include "oneuptime.effectiveResources" (dict "Values" .Values "Service" "postgresql" "Configured" .Values.postgresql.primary.resources) | fromYaml -}}
{{- $memLimit := (($effRes).limits).memory -}}
{{- if $memLimit -}}
{{- $derived := include "oneuptime.postgres.derivedMemoryParams" $memLimit | fromYaml -}}
{{- if $derived.shared_buffers -}}
{{- $conf = regexReplaceAll `(?m)^shared_buffers = 256MB$` $conf (printf "shared_buffers = %s" $derived.shared_buffers) -}}
{{- end -}}
{{- if $derived.effective_cache_size -}}
{{- $conf = regexReplaceAll `(?m)^effective_cache_size = 3GB$` $conf (printf "effective_cache_size = %s" $derived.effective_cache_size) -}}
{{- end -}}
{{- end -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- $maxConn := int ($cfg.postgresMaxConnections | default 500) -}}
{{- if gt $maxConn 500 -}}
{{- $conf = regexReplaceAll `(?m)^max_connections = 500$` $conf (printf "max_connections = %d" $maxConn) -}}
{{- end -}}
{{- end -}}
{{- $conf -}}
{{- end -}}

{{- define "oneuptime.postgresql.shmSizeLimit" -}}
{{- $configured := ((.Values.postgresql.primary).shmVolume).sizeLimit | default "1Gi" -}}
{{- if ne (toString $configured) "1Gi" -}}
{{- $configured -}}
{{- else -}}
{{- $effRes := include "oneuptime.effectiveResources" (dict "Values" .Values "Service" "postgresql" "Configured" .Values.postgresql.primary.resources) | fromYaml -}}
{{- $memLimit := (($effRes).limits).memory -}}
{{- if $memLimit -}}
{{- $derived := include "oneuptime.postgres.derivedMemoryParams" $memLimit | fromYaml -}}
{{- $derived.shm_size_limit | default "1Gi" -}}
{{- else -}}
1Gi
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Effective ClickHouse config.xml for the built-in StatefulSet. Scales
mark_cache_size and index_mark_cache_size under `scale:` when those lines still
hold the stock defaults.
*/}}
{{- define "oneuptime.clickhouse.configuration" -}}
{{- $conf := .Values.clickhouse.configuration -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if ($cfg.clickhouse).markCacheSize -}}
{{- $conf = regexReplaceAll `<mark_cache_size>536870912</mark_cache_size>` $conf (printf "<mark_cache_size>%s</mark_cache_size>" $cfg.clickhouse.markCacheSize) -}}
{{- end -}}
{{- if ($cfg.clickhouse).indexMarkCacheSize -}}
{{- $conf = regexReplaceAll `<index_mark_cache_size>268435456</index_mark_cache_size>` $conf (printf "<index_mark_cache_size>%s</index_mark_cache_size>" $cfg.clickhouse.indexMarkCacheSize) -}}
{{- end -}}
{{- end -}}
{{- $conf -}}
{{- end -}}

{{/*
Merge chart-wide and per-service extraEnv / extraVolumes / extraVolumeMounts.
Distinct entries from both lists are preserved; when both lists define an entry
with the same key (`name` for env/volumes, `mountPath` for volumeMounts), the
per-service entry wins and no duplicate is emitted.

Given Root (the chart's root context), they start from the volume, mount and
NODE_EXTRA_CA_CERTS of ssl.trustedCaBundle (templates/_trusted-ca.tpl,
#12974), which either list overrides by the same key.
*/}}
{{- define "oneuptime.mergeExtraEnv" -}}
{{- $global := .Global | default list -}}
{{- $service := .Service | default list -}}
{{- $serviceKeys := dict -}}
{{- range $service -}}
{{- if .name -}}{{- $_ := set $serviceKeys (toString .name) true -}}{{- end -}}
{{- end -}}
{{- $merged := include "oneuptime.trustedCa.entries" (dict "Root" .Root "Kind" "env" "Global" $global "Service" $service) | fromYamlArray -}}
{{- range $global -}}
{{- if or (not .name) (not (hasKey $serviceKeys (toString .name))) -}}
{{- $merged = append $merged . -}}
{{- end -}}
{{- end -}}
{{- range $service -}}
{{- $merged = append $merged . -}}
{{- end -}}
{{- if $merged -}}
{{- toYaml $merged -}}
{{- end -}}
{{- end -}}

{{/*
The names a container's merged extraEnv sets, as {"names": [...]}: ExtraEnv
is a list, or the YAML oneuptime.mergeExtraEnv renders. The chart leaves its
own entry of such a name out of the container, so it has one entry of that
name and extraEnv's wins, as it always did: of two entries of one name the
kubelet keeps the last, and Kubernetes warns that it "hides previous
definition". GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS (oneuptime.env.gracefulShutdown),
HTTPS_PROXY, HTTP_PROXY and NO_PROXY (oneuptime.env.outboundProxy) and
LOG_LEVEL (oneuptime.env.common, probe.yaml, global-runner.yaml; #13019) are
left out so.
*/}}
{{- define "oneuptime.extraEnvNames" -}}
{{- $extraEnv := .ExtraEnv | default list -}}
{{- if kindIs "string" $extraEnv -}}
{{- $extraEnv = fromYamlArray $extraEnv -}}
{{- end -}}
{{- $names := list -}}
{{- range $extraEnv -}}
{{- if and (kindIs "map" .) .name -}}
{{- $names = append $names (toString .name) -}}
{{- end -}}
{{- end -}}
{{- dict "names" (uniq $names) | toJson -}}
{{- end -}}

{{- define "oneuptime.mergeExtraVolumes" -}}
{{- $global := .Global | default list -}}
{{- $service := .Service | default list -}}
{{- $serviceKeys := dict -}}
{{- range $service -}}
{{- if .name -}}{{- $_ := set $serviceKeys (toString .name) true -}}{{- end -}}
{{- end -}}
{{- $merged := include "oneuptime.trustedCa.entries" (dict "Root" .Root "Kind" "volume" "Global" $global "Service" $service) | fromYamlArray -}}
{{- range $global -}}
{{- if or (not .name) (not (hasKey $serviceKeys (toString .name))) -}}
{{- $merged = append $merged . -}}
{{- end -}}
{{- end -}}
{{- range $service -}}
{{- $merged = append $merged . -}}
{{- end -}}
{{- if $merged -}}
{{- toYaml $merged -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.mergeExtraVolumeMounts" -}}
{{- $global := .Global | default list -}}
{{- $service := .Service | default list -}}
{{- $serviceKeys := dict -}}
{{- range $service -}}
{{- if .mountPath -}}{{- $_ := set $serviceKeys (toString .mountPath) true -}}{{- end -}}
{{- end -}}
{{- $merged := include "oneuptime.trustedCa.entries" (dict "Root" .Root "Kind" "volumeMount" "Global" $global "Service" $service) | fromYamlArray -}}
{{- range $global -}}
{{- if or (not .mountPath) (not (hasKey $serviceKeys (toString .mountPath))) -}}
{{- $merged = append $merged . -}}
{{- end -}}
{{- end -}}
{{- range $service -}}
{{- $merged = append $merged . -}}
{{- end -}}
{{- if $merged -}}
{{- toYaml $merged -}}
{{- end -}}
{{- end -}}

{{/*
Pod terminationGracePeriodSeconds with explicit 0 preserved.
*/}}
{{- define "oneuptime.terminationGracePeriodSeconds" -}}
{{- if not (kindIs "invalid" .ServiceValue) -}}
{{- int .ServiceValue -}}
{{- else -}}
{{- int .Default -}}
{{- end -}}
{{- end -}}

{{/*
Container lifecycle preStop hook (`sleep <N>`) so kube-proxy / cloud load
balancers drain endpoints before the process stops accepting connections.
Set preStopSleepSeconds: 0 to omit.
*/}}
{{- define "oneuptime.preStopLifecycle" -}}
{{- $secs := int (.DefaultSeconds | default 0) -}}
{{- if not (kindIs "invalid" .ServiceSeconds) -}}
{{- $secs = int .ServiceSeconds -}}
{{- end -}}
{{- if gt $secs 0 }}
lifecycle:
  preStop:
    exec:
      command:
        - /bin/sh
        - -c
        - {{ printf "sleep %d" $secs | quote }}
{{- end -}}
{{- end -}}

{{/*
GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS for a pod that runs OneUptime's code
(#12921): the time Kubernetes gives the process after SIGTERM - the pod's
terminationGracePeriodSeconds less its preStop sleep - less 5 seconds, and
at least 5 seconds. The process then finishes, or gives up and says what it
gave up on, before Kubernetes kills it, and its queue workers use that time
to finish their jobs. Takes the same values the two helpers above take, and
the merged ExtraEnv: an extraEnv entry of the same name wins
(oneuptime.extraEnvNames).
*/}}
{{- define "oneuptime.env.gracefulShutdown" -}}
{{- $grace := int (include "oneuptime.terminationGracePeriodSeconds" (dict "ServiceValue" .TerminationGracePeriodSeconds "Default" .DefaultTerminationGracePeriodSeconds)) -}}
{{- $preStop := int (.DefaultPreStopSleepSeconds | default 0) -}}
{{- if not (kindIs "invalid" .PreStopSleepSeconds) -}}
{{- $preStop = int .PreStopSleepSeconds -}}
{{- end -}}
{{- $setInExtraEnv := (include "oneuptime.extraEnvNames" (dict "ExtraEnv" .ExtraEnv) | fromJson).names -}}
{{- if not (has "GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS" $setInExtraEnv) }}
- name: GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS
  value: {{ mul (max 5 (sub (sub $grace (max 0 $preStop)) 5)) 1000 | quote }}
{{- end -}}
{{- end -}}

{{/*
Emit NODE_MAX_HEAP_MB when explicitly configured on a service or when 75% of
the container's effective memory limit exceeds the image's default 8096 MB cap
(e.g. 16-64 GiB pods).
*/}}
{{- define "oneuptime.env.nodeMaxHeapMb" -}}
{{- $heapMb := int64 0 -}}
{{- if and (not (kindIs "invalid" .NodeMaxHeapMb)) (gt (int64 .NodeMaxHeapMb) 0) -}}
{{- $heapMb = int64 .NodeMaxHeapMb -}}
{{- else if ((.Resources).limits).memory -}}
{{- $bytes := include "oneuptime.memoryToBytes" .Resources.limits.memory | int64 -}}
{{- $target := div (mul (div $bytes 1048576) 75) 100 -}}
{{- if gt $target 8096 -}}
{{- $heapMb = $target -}}
{{- end -}}
{{- end -}}
{{- if gt $heapMb 0 }}
- name: NODE_MAX_HEAP_MB
  value: {{ $heapMb | quote }}
{{- end -}}
{{- end -}}

{{/*
ClickHouse tiered storage XML (`<storage_configuration>`) for S3, GCS, or Azure
Blob Storage cold tiering. Shared by standalone ClickHouse (`clickhouse.tieredStorage`)
and the Altinity ClickHouse operator (`clickhouseOperator.altinity.storage`).
Credentials are injected via ClickHouse `from_env` so secrets are never written
into ConfigMaps or ClickHouseInstallation CRDs.
*/}}
{{- define "oneuptime.clickhouse.tieredStorageXml" -}}
{{- $storage := .Storage | default dict -}}
{{- $prefix := .ValuePrefix | default "clickhouse.tieredStorage" -}}
{{- if $storage.enabled -}}
{{- $type := trim (toString ($storage.type | default "s3")) | lower -}}
{{- if not (has $type (list "s3" "gcs" "azure")) -}}
{{- fail (printf "%s.type is %q; supported values are \"s3\", \"gcs\", and \"azure\"." $prefix $type) -}}
{{- end -}}
{{- $diskName := trim (toString ($storage.diskName | default "cold_object_storage")) -}}
{{- $policyName := trim (toString ($storage.policyName | default "hot_to_cold")) -}}
{{- $moveFactor := toString ($storage.moveFactor | default "0.2") -}}
{{- $cache := $storage.cache | default dict -}}
{{- $cacheEnabled := true -}}
{{- if kindIs "bool" $cache.enabled -}}{{- $cacheEnabled = $cache.enabled -}}{{- end -}}
{{- $cachePath := $cache.path | default (printf "/var/lib/clickhouse/disks/%s_cache/" $diskName) -}}
{{- $cacheMaxSize := $cache.maxSize | default "10Gi" -}}
{{- $cacheBytes := include "oneuptime.memoryToBytes" $cacheMaxSize | int64 -}}
{{- if and $cacheEnabled (le $cacheBytes 0) -}}
{{- fail (printf "%s.cache.maxSize is %q, which is not a valid byte quantity (e.g. \"10Gi\")." $prefix (toString $cacheMaxSize)) -}}
{{- end -}}
{{- $s3 := $storage.s3 | default dict -}}
{{- $gcs := $storage.gcs | default dict -}}
{{- $azure := $storage.azure | default dict -}}
{{- if eq $type "s3" -}}
{{- if not (trim (toString (default "" $s3.endpoint))) -}}
{{- fail (printf "%s.s3.endpoint is required when %s.enabled is true and type is \"s3\"." $prefix $prefix) -}}
{{- end -}}
{{- $useEnvCreds := true -}}
{{- if kindIs "bool" $s3.useEnvironmentCredentials -}}{{- $useEnvCreds = $s3.useEnvironmentCredentials -}}{{- end -}}
{{- if and (not $useEnvCreds) (not (($s3.existingSecret).name)) (not (and $s3.accessKeyId $s3.secretAccessKey)) -}}
{{- fail (printf "%s.s3.useEnvironmentCredentials is false; set %s.s3.existingSecret.name or both accessKeyId and secretAccessKey." $prefix $prefix) -}}
{{- end -}}
{{- else if eq $type "gcs" -}}
{{- if not (trim (toString (default "" $gcs.endpoint))) -}}
{{- fail (printf "%s.gcs.endpoint is required when %s.enabled is true and type is \"gcs\"." $prefix $prefix) -}}
{{- end -}}
{{- $useEnvCreds := false -}}
{{- if kindIs "bool" $gcs.useEnvironmentCredentials -}}{{- $useEnvCreds = $gcs.useEnvironmentCredentials -}}{{- end -}}
{{- if and (not $useEnvCreds) (not (($gcs.existingSecret).name)) (not (and $gcs.accessKeyId $gcs.secretAccessKey)) -}}
{{- fail (printf "%s.gcs.useEnvironmentCredentials is false; set %s.gcs.existingSecret.name or both accessKeyId and secretAccessKey (GCS HMAC keys)." $prefix $prefix) -}}
{{- end -}}
{{- else if eq $type "azure" -}}
{{- if not (trim (toString (default "" $azure.containerName))) -}}
{{- fail (printf "%s.azure.containerName is required when %s.enabled is true and type is \"azure\"." $prefix $prefix) -}}
{{- end -}}
{{- $useWi := false -}}
{{- if kindIs "bool" $azure.useWorkloadIdentity -}}{{- $useWi = $azure.useWorkloadIdentity -}}{{- end -}}
{{- $hasConnStr := or (trim (toString (default "" $azure.connectionString))) (and (($azure.existingSecret).name) (($azure.existingSecret).connectionStringKey)) -}}
{{- if and (not $hasConnStr) (not (trim (toString (default "" $azure.storageAccountUrl)))) -}}
{{- fail (printf "%s.azure.storageAccountUrl is required when %s.enabled is true and type is \"azure\" without a connectionString." $prefix $prefix) -}}
{{- end -}}
{{- if and (not $useWi) (not $hasConnStr) (not (($azure.existingSecret).name)) (not (and $azure.accountName $azure.accountKey)) -}}
{{- fail (printf "%s.azure.useWorkloadIdentity is false; set %s.azure.existingSecret.name, connectionString, or both accountName and accountKey." $prefix $prefix) -}}
{{- end -}}
{{- end }}
<clickhouse>
    <storage_configuration>
        <disks>
            <{{ $diskName }}>
                {{- if eq $type "s3" }}
                {{- $useEnvCreds := true }}
                {{- if kindIs "bool" $s3.useEnvironmentCredentials -}}{{- $useEnvCreds = $s3.useEnvironmentCredentials -}}{{- end }}
                <type>s3</type>
                <endpoint>{{ trim (toString $s3.endpoint) }}</endpoint>
                {{- if $useEnvCreds }}
                <use_environment_credentials>true</use_environment_credentials>
                {{- else }}
                <access_key_id from_env="CLICKHOUSE_S3_ACCESS_KEY_ID" />
                <secret_access_key from_env="CLICKHOUSE_S3_SECRET_ACCESS_KEY" />
                {{- end }}
                {{- else if eq $type "gcs" }}
                {{- $useEnvCreds := false }}
                {{- if kindIs "bool" $gcs.useEnvironmentCredentials -}}{{- $useEnvCreds = $gcs.useEnvironmentCredentials -}}{{- end }}
                <type>s3</type>
                <endpoint>{{ trim (toString $gcs.endpoint) }}</endpoint>
                {{- if $useEnvCreds }}
                <use_environment_credentials>true</use_environment_credentials>
                {{- else }}
                <access_key_id from_env="CLICKHOUSE_GCS_ACCESS_KEY_ID" />
                <secret_access_key from_env="CLICKHOUSE_GCS_SECRET_ACCESS_KEY" />
                {{- end }}
                {{- else if eq $type "azure" }}
                {{- $useWi := false }}
                {{- if kindIs "bool" $azure.useWorkloadIdentity -}}{{- $useWi = $azure.useWorkloadIdentity -}}{{- end }}
                {{- $hasConnStr := or (trim (toString (default "" $azure.connectionString))) (and (($azure.existingSecret).name) (($azure.existingSecret).connectionStringKey)) }}
                <type>azure_blob_storage</type>
                {{- if $useWi }}
                <storage_account_url>{{ trim (toString $azure.storageAccountUrl) }}</storage_account_url>
                <container_name>{{ trim (toString $azure.containerName) }}</container_name>
                <use_workload_identity>true</use_workload_identity>
                {{- else if $hasConnStr }}
                <connection_string from_env="CLICKHOUSE_AZURE_CONNECTION_STRING" />
                <container_name>{{ trim (toString $azure.containerName) }}</container_name>
                {{- else }}
                <storage_account_url>{{ trim (toString $azure.storageAccountUrl) }}</storage_account_url>
                <container_name>{{ trim (toString $azure.containerName) }}</container_name>
                <account_name from_env="CLICKHOUSE_AZURE_ACCOUNT_NAME" />
                <account_key from_env="CLICKHOUSE_AZURE_ACCOUNT_KEY" />
                {{- end }}
                {{- end }}
                <metadata_path>/var/lib/clickhouse/disks/{{ $diskName }}/</metadata_path>
            </{{ $diskName }}>
            {{- if $cacheEnabled }}
            <{{ $diskName }}_cache>
                <type>cache</type>
                <disk>{{ $diskName }}</disk>
                <path>{{ $cachePath }}</path>
                <max_size>{{ $cacheBytes }}</max_size>
            </{{ $diskName }}_cache>
            {{- end }}
        </disks>
        <policies>
            <{{ $policyName }}>
                <volumes>
                    <hot>
                        <disk>default</disk>
                    </hot>
                    <cold>
                        <disk>{{ if $cacheEnabled }}{{ $diskName }}_cache{{ else }}{{ $diskName }}{{ end }}</disk>
                        <prefer_not_to_merge>true</prefer_not_to_merge>
                    </cold>
                </volumes>
                <move_factor>{{ $moveFactor }}</move_factor>
            </{{ $policyName }}>
        </policies>
    </storage_configuration>
    {{- if $storage.setAsDefaultPolicy }}
    <merge_tree>
        <storage_policy>{{ $policyName }}</storage_policy>
    </merge_tree>
    {{- end }}
</clickhouse>
{{- end -}}
{{- end -}}

{{/*
The cold tier's secrets that the values set inline: s3.secretAccessKey,
gcs.secretAccessKey, azure.connectionString or azure.accountKey, whichever
oneuptime.clickhouse.tieredStorageEnv hands the ClickHouse pods. As JSON, by
their key in <release>-secrets, each trimmed as oneuptime.envValue trims it:

  {"<KeyPrefix>-s3-secret-access-key": {"setting": "<ValuePrefix>.s3.secretAccessKey", "value": "..."}}

oneuptime.generatedSecrets keeps them in <release>-secrets, and the pods read
them from there, so that no pod spec holds them (#12865). None when the tier
reads its credentials from its environment (useEnvironmentCredentials,
useWorkloadIdentity) or from a Secret of the user's (existingSecret.name).
The ids that go with them (accessKeyId, accountName) stay in the spec.

  include "oneuptime.clickhouse.tieredStorageInline" (dict "Storage" .Values.clickhouse.tieredStorage
    "KeyPrefix" "clickhouse-tiered-storage" "ValuePrefix" "clickhouse.tieredStorage") | fromJson
*/}}
{{- define "oneuptime.clickhouse.tieredStorageInline" -}}
{{- $storage := .Storage | default dict -}}
{{- $keyPrefix := .KeyPrefix | default "clickhouse-tiered-storage" -}}
{{- $valuePrefix := .ValuePrefix | default "clickhouse.tieredStorage" -}}
{{- $inline := dict -}}
{{- if $storage.enabled -}}
{{- $type := trim (toString ($storage.type | default "s3")) | lower -}}
{{- $secret := list -}}
{{- if eq $type "s3" -}}
{{- $s3 := $storage.s3 | default dict -}}
{{- $useEnvCreds := true -}}
{{- if kindIs "bool" $s3.useEnvironmentCredentials -}}{{- $useEnvCreds = $s3.useEnvironmentCredentials -}}{{- end -}}
{{- if and (not $useEnvCreds) (not (($s3.existingSecret).name)) -}}
{{- $secret = list "s3-secret-access-key" "s3.secretAccessKey" $s3.secretAccessKey -}}
{{- end -}}
{{- else if eq $type "gcs" -}}
{{- $gcs := $storage.gcs | default dict -}}
{{- $useEnvCreds := false -}}
{{- if kindIs "bool" $gcs.useEnvironmentCredentials -}}{{- $useEnvCreds = $gcs.useEnvironmentCredentials -}}{{- end -}}
{{- if and (not $useEnvCreds) (not (($gcs.existingSecret).name)) -}}
{{- $secret = list "gcs-secret-access-key" "gcs.secretAccessKey" $gcs.secretAccessKey -}}
{{- end -}}
{{- else if eq $type "azure" -}}
{{- $azure := $storage.azure | default dict -}}
{{- $useWi := false -}}
{{- if kindIs "bool" $azure.useWorkloadIdentity -}}{{- $useWi = $azure.useWorkloadIdentity -}}{{- end -}}
{{- if and (not $useWi) (not (($azure.existingSecret).name)) -}}
{{- if trim (toString (default "" $azure.connectionString)) -}}
{{- $secret = list "azure-connection-string" "azure.connectionString" $azure.connectionString -}}
{{- else -}}
{{- $secret = list "azure-account-key" "azure.accountKey" $azure.accountKey -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if $secret -}}
{{- $value := trim (toString (default "" (index $secret 2))) -}}
{{- if $value -}}
{{- $_ := set $inline (printf "%s-%s" $keyPrefix (index $secret 0)) (dict "setting" (printf "%s.%s" $valuePrefix (index $secret 1)) "value" $value) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toJson $inline -}}
{{- end -}}

{{/*
Env entries supplying ClickHouse cold-tier credentials referenced via `from_env`
in `oneuptime.clickhouse.tieredStorageXml`. A secret set inline is read from
<release>-secrets (oneuptime.clickhouse.tieredStorageInline; Release is
.Release, KeyPrefix and ValuePrefix as there), and ONEUPTIME_SECRETS_REVISION
restarts the pods when it changes.
*/}}
{{- define "oneuptime.clickhouse.tieredStorageEnv" -}}
{{- $storage := .Storage | default dict -}}
{{- $inline := include "oneuptime.clickhouse.tieredStorageInline" . | fromJson -}}
{{- $secretName := printf "%s-secrets" .Release.Name -}}
{{- $keyPrefix := .KeyPrefix | default "clickhouse-tiered-storage" -}}
{{- if $storage.enabled -}}
{{- $type := trim (toString ($storage.type | default "s3")) | lower -}}
{{- if eq $type "s3" -}}
{{- $s3 := $storage.s3 | default dict -}}
{{- $useEnvCreds := true -}}
{{- if kindIs "bool" $s3.useEnvironmentCredentials -}}{{- $useEnvCreds = $s3.useEnvironmentCredentials -}}{{- end -}}
{{- if not $useEnvCreds }}
- name: CLICKHOUSE_S3_ACCESS_KEY_ID
  {{- if ($s3.existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ $s3.existingSecret.name | quote }}
      key: {{ ($s3.existingSecret.accessKeyIdKey | default "access-key-id") | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $s3.accessKeyId }}
  {{- end }}
- name: CLICKHOUSE_S3_SECRET_ACCESS_KEY
  {{- if ($s3.existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ $s3.existingSecret.name | quote }}
      key: {{ ($s3.existingSecret.secretAccessKeyKey | default "secret-access-key") | quote }}
  {{- else if hasKey $inline (printf "%s-s3-secret-access-key" $keyPrefix) }}
  valueFrom:
    secretKeyRef:
      name: {{ $secretName | quote }}
      key: {{ printf "%s-s3-secret-access-key" $keyPrefix | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $s3.secretAccessKey }}
  {{- end }}
{{- end -}}
{{- else if eq $type "gcs" -}}
{{- $gcs := $storage.gcs | default dict -}}
{{- $useEnvCreds := false -}}
{{- if kindIs "bool" $gcs.useEnvironmentCredentials -}}{{- $useEnvCreds = $gcs.useEnvironmentCredentials -}}{{- end -}}
{{- if not $useEnvCreds }}
- name: CLICKHOUSE_GCS_ACCESS_KEY_ID
  {{- if ($gcs.existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ $gcs.existingSecret.name | quote }}
      key: {{ ($gcs.existingSecret.accessKeyIdKey | default "access-key-id") | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $gcs.accessKeyId }}
  {{- end }}
- name: CLICKHOUSE_GCS_SECRET_ACCESS_KEY
  {{- if ($gcs.existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ $gcs.existingSecret.name | quote }}
      key: {{ ($gcs.existingSecret.secretAccessKeyKey | default "secret-access-key") | quote }}
  {{- else if hasKey $inline (printf "%s-gcs-secret-access-key" $keyPrefix) }}
  valueFrom:
    secretKeyRef:
      name: {{ $secretName | quote }}
      key: {{ printf "%s-gcs-secret-access-key" $keyPrefix | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $gcs.secretAccessKey }}
  {{- end }}
{{- end -}}
{{- else if eq $type "azure" -}}
{{- $azure := $storage.azure | default dict -}}
{{- $useWi := false -}}
{{- if kindIs "bool" $azure.useWorkloadIdentity -}}{{- $useWi = $azure.useWorkloadIdentity -}}{{- end -}}
{{- if not $useWi -}}
{{- $hasConnStr := or (trim (toString (default "" $azure.connectionString))) (and (($azure.existingSecret).name) (($azure.existingSecret).connectionStringKey)) -}}
{{- if $hasConnStr }}
- name: CLICKHOUSE_AZURE_CONNECTION_STRING
  {{- if ($azure.existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ $azure.existingSecret.name | quote }}
      key: {{ ($azure.existingSecret.connectionStringKey | default "connection-string") | quote }}
  {{- else if hasKey $inline (printf "%s-azure-connection-string" $keyPrefix) }}
  valueFrom:
    secretKeyRef:
      name: {{ $secretName | quote }}
      key: {{ printf "%s-azure-connection-string" $keyPrefix | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $azure.connectionString }}
  {{- end }}
{{- else }}
- name: CLICKHOUSE_AZURE_ACCOUNT_NAME
  {{- if ($azure.existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ $azure.existingSecret.name | quote }}
      key: {{ ($azure.existingSecret.accountNameKey | default "account-name") | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $azure.accountName }}
  {{- end }}
- name: CLICKHOUSE_AZURE_ACCOUNT_KEY
  {{- if ($azure.existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ $azure.existingSecret.name | quote }}
      key: {{ ($azure.existingSecret.accountKeyKey | default "account-key") | quote }}
  {{- else if hasKey $inline (printf "%s-azure-account-key" $keyPrefix) }}
  valueFrom:
    secretKeyRef:
      name: {{ $secretName | quote }}
      key: {{ printf "%s-azure-account-key" $keyPrefix | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $azure.accountKey }}
  {{- end }}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if $inline }}
- name: ONEUPTIME_SECRETS_REVISION
  value: {{ toJson $inline | sha256sum | quote }}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The `maxmemory` the bundled Valkey runs with, as valkey.conf takes it, or
nothing at all when there is no cap to set.

  - `valkey.maxmemory`, when set, wins. It takes valkey.conf's own forms
    ("3gb", "512mb", a byte count) or a Kubernetes quantity ("3Gi"), which
    valkey.conf does not read and is written out as bytes.
  - Otherwise it is a share of the container's memory limit,
    `valkey.maxmemoryPercentOfMemoryLimit`: 75% by default, 60% with
    persistence on, because an AOF rewrite forks the server and the fork's
    copy-on-write pages count against the same limit. The rest is headroom for
    what maxmemory does not count: allocator fragmentation, client buffers and
    the fork. A cap at the limit itself would have the kernel OOM-kill the
    server before Valkey ever refused a write.
  - No limit and no `valkey.maxmemory`: nothing, and Valkey grows without
    bound until the node runs out of memory.

Usage:
{{- include "oneuptime.valkey.maxmemory" . }}
*/}}
{{- define "oneuptime.valkey.maxmemory" -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- $explicit := $valkey.maxmemory -}}
{{- if and (not (kindIs "invalid" $explicit)) (ne (toString $explicit) "") -}}
{{- if or (kindIs "float64" $explicit) (kindIs "int64" $explicit) (kindIs "int" $explicit) -}}
{{- printf "%d" (int64 $explicit) -}}
{{- else -}}
{{- $value := trim (toString $explicit) -}}
{{- if regexMatch `^[0-9]+(\.[0-9]+)?(Ki|Mi|Gi|Ti|k|M|G|T)$` $value -}}
{{- include "oneuptime.memoryToBytes" $value -}}
{{- else if regexMatch `^[0-9]+([kKmMgG][bB]?|[bB])?$` $value -}}
{{- $value -}}
{{- else -}}
{{- fail (printf "valkey.maxmemory is %q, which is not a memory size. Use valkey.conf's own form (\"3gb\", \"512mb\", or a number of bytes) or a Kubernetes quantity (\"3Gi\")." $value) -}}
{{- end -}}
{{- end -}}
{{- else -}}
{{- $resources := include "oneuptime.valkey.resources" . | fromYaml -}}
{{- $limit := (($resources).limits).memory -}}
{{- if $limit -}}
{{- $percent := $valkey.maxmemoryPercentOfMemoryLimit -}}
{{- if or (kindIs "invalid" $percent) (eq (toString $percent) "") -}}
{{- $percent = ternary 60 75 (not (not ((($valkey).master).persistence).enabled)) -}}
{{- end -}}
{{- if or (lt (int64 $percent) 1) (gt (int64 $percent) 100) -}}
{{- fail (printf "valkey.maxmemoryPercentOfMemoryLimit is %v; it is a percentage of the container's memory limit, from 1 to 100." $percent) -}}
{{- end -}}
{{- $bytes := div (mul (include "oneuptime.memoryToBytes" $limit | int64) (int64 $percent)) 100 -}}
{{- if le (int64 $bytes) 0 -}}
{{- fail (printf "valkey.master.resources.limits.memory is %q, which this chart cannot read as a memory size to derive Valkey's maxmemory from. Use a Kubernetes quantity such as \"4Gi\", or set valkey.maxmemory." (toString $limit)) -}}
{{- end -}}
{{- $bytes -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.image.tag" -}}
  {{- $values := .Values -}}
  {{- $tag := default "release" $values.image.tag -}}
  {{- $imageType := default "community-edition" $values.image.type -}}
  {{- if and (eq $imageType "enterprise-edition") (not (contains "enterprise" $tag)) }}
    {{- printf "enterprise-%s" $tag -}}
  {{- else -}}
    {{- $tag -}}
  {{- end -}}
{{- end -}}

{{/*
global.imageRegistry, without a trailing slash: the registry every image the
chart builds a reference for comes from, in place of Docker Hub. Empty when it
is not set.
*/}}
{{- define "oneuptime.globalImageRegistry" -}}
  {{- trimSuffix "/" (toString ((((.Values).global).imageRegistry) | default "")) -}}
{{- end -}}

{{- define "oneuptime.image" -}}
  {{- $values := .Values -}}
  {{- $service := .ServiceName -}}
  {{- $imageName := default $service .ImageName -}}
  {{- $registry := include "oneuptime.globalImageRegistry" (dict "Values" $values) | default $values.image.registry -}}
  {{- $default := printf "%s/%s/%s:%s" $registry $values.image.repository $imageName (include "oneuptime.image.tag" (dict "Values" $values)) -}}
  {{- include "oneuptime.imageReference" (dict "Values" $values "Key" $imageName "Default" $default) -}}
{{- end -}}

{{/*
The image one component runs, by its key - app, nginx, probe, runner, home,
test, postgres, clickhouse, clickhouseKeeper, valkey, pgbouncer, vllm, kubectl
- or `Default`, the reference the chart builds from its own values, when
nothing replaces it:

  global.azure.images.<key>   {registry, image, tag | digest}. A Microsoft
                              Marketplace Kubernetes application lists every
                              image there; Microsoft copies them to its own
                              registry and rewrites these values at install.
  image.overrides.<key>       a full reference, as the Google Cloud Marketplace
                              deployer passes its images.

Both are used exactly as written. Otherwise the reference is `Default`, with
global.imageRegistry in front of it when that is set and `Default` does not
already name a registry: "postgres:15" becomes
"registry.example.com/postgres:15", while "ghcr.io/cloudnative-pg/postgresql:17"
or a repository someone wrote with their own registry in it stays as it is. A
first path segment names a registry when it holds a "." or a ":" or is
"localhost", as Docker reads an image name.

Usage:
  image: {{`{{ include "oneuptime.imageReference" (dict "Values" .Values "Key" "postgres" "Default" "postgres:15") }}`}}
*/}}
{{- define "oneuptime.imageReference" -}}
  {{- $azureImages := (((.Values.global).azure).images) | default dict -}}
  {{- $azure := get $azureImages .Key -}}
  {{- $overrides := ((.Values.image).overrides) | default dict -}}
  {{- $override := get $overrides .Key -}}
  {{- if and $azure (kindIs "map" $azure) $azure.image -}}
    {{- $name := ternary (printf "%s/%s" $azure.registry $azure.image) $azure.image (not (empty $azure.registry)) -}}
    {{- if $azure.digest -}}
      {{- printf "%s@%s" $name $azure.digest -}}
    {{- else -}}
      {{- printf "%s:%s" $name (toString $azure.tag) -}}
    {{- end -}}
  {{- else if and (kindIs "map" $override) $override.repository -}}
    {{- /* {registry, repository, tag | digest}: the form AWS Marketplace checks and rewrites */ -}}
    {{- $name := ternary (printf "%s/%s" $override.registry $override.repository) $override.repository (not (empty $override.registry)) -}}
    {{- if $override.digest -}}
      {{- printf "%s@%s" $name $override.digest -}}
    {{- else if $override.tag -}}
      {{- printf "%s:%s" $name (toString $override.tag) -}}
    {{- else -}}
      {{- $name -}}
    {{- end -}}
  {{- else if and $override (kindIs "string" $override) -}}
    {{- $override -}}
  {{- else -}}
    {{- $registry := include "oneuptime.globalImageRegistry" (dict "Values" .Values) -}}
    {{- $first := first (splitList "/" .Default) -}}
    {{- $namesRegistry := and (contains "/" .Default) (or (contains "." $first) (contains ":" $first) (eq $first "localhost")) -}}
    {{- if and $registry (not $namesRegistry) -}}
      {{- printf "%s/%s" $registry .Default -}}
    {{- else -}}
      {{- .Default -}}
    {{- end -}}
  {{- end -}}
{{- end -}}

{{/*
The service account the OneUptime app and worker pods run as: `name`, or
"<release>-oneuptime" for one the chart creates. Empty runs them as the
namespace's default service account.
*/}}
{{- define "oneuptime.serviceAccountName" -}}
  {{- $serviceAccount := .Values.serviceAccount | default dict -}}
  {{- if $serviceAccount.name -}}
    {{- $serviceAccount.name -}}
  {{- else if $serviceAccount.create -}}
    {{- printf "%s-oneuptime" .Release.Name -}}
  {{- end -}}
{{- end -}}

{{/*
Billing this Enterprise installation through the cloud marketplace it was
bought on (enterpriseMarketplace). Every process that runs the App image
(app, worker, telemetry writer) is told WHICH marketplace, because the
license each of them enforces is the marketplace's (ee/Server/License/
MarketplaceLicense.ts). Only the app and the worker, which run the usage job,
are given what reporting needs (Reporter=true): Microsoft's extension
identity, plan and resource, and Google's reporting secret - so a wrong
secret name can only ever stop those two.
*/}}
{{- define "oneuptime.env.enterpriseMarketplace" }}
{{- $marketplace := .Values.enterpriseMarketplace | default dict }}
{{- if $marketplace.provider }}
- name: ENTERPRISE_MARKETPLACE
  value: {{ $marketplace.provider | quote }}
{{- if .Reporter }}
{{- if eq $marketplace.provider "aws" }}
{{- if (($marketplace.aws).region) }}
- name: ENTERPRISE_MARKETPLACE_AWS_REGION
  value: {{ $marketplace.aws.region | quote }}
{{- end }}
{{- else if eq $marketplace.provider "azure" }}
{{- $azure := ((.Values.global).azure) | default dict }}
- name: ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID
  value: {{ default "" (($azure.extension).resourceId) | quote }}
- name: ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID
  value: {{ default "" (($azure.marketplace).planId) | quote }}
- name: ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID
  value: {{ default "" (($azure.identity).clientId) | quote }}
{{- else if eq $marketplace.provider "google-cloud" }}
{{- $google := $marketplace.googleCloud | default dict }}
- name: ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME
  value: {{ default "" $google.serviceName | quote }}
{{- if $google.reportingSecret }}
- name: ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID
  valueFrom:
    secretKeyRef:
      name: {{ $google.reportingSecret | quote }}
      key: consumer-id
- name: ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID
  valueFrom:
    secretKeyRef:
      name: {{ $google.reportingSecret | quote }}
      key: entitlement-id
- name: ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY
  valueFrom:
    secretKeyRef:
      name: {{ $google.reportingSecret | quote }}
      key: reporting-key
{{- end }}
{{- end }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Resolve the REAL Postgres backend (built-in StatefulSet, CloudNativePG, or
externalPostgres) — never the pgbouncer pooler. These are what pgbouncer points
its upstream at, and what the app points at directly when pgbouncer is disabled.
*/}}
{{- define "oneuptime.postgres.backendHost" -}}
{{- if include "oneuptime.postgres.onCnpg" . -}}
{{ .Release.Name }}-postgresql-cnpg-rw.{{ .Release.Namespace }}.svc.{{ .Values.global.clusterDomain }}
{{- else if .Values.postgresql.enabled -}}
{{ .Release.Name }}-postgresql.{{ .Release.Namespace }}.svc.{{ .Values.global.clusterDomain }}
{{- else -}}
{{ .Values.externalPostgres.host }}
{{- end -}}
{{- end -}}

{{- define "oneuptime.postgres.backendPort" -}}
{{- if include "oneuptime.postgres.onCnpg" . -}}
5432
{{- else if .Values.postgresql.enabled -}}
{{ .Values.postgresql.primary.service.ports.postgresql }}
{{- else -}}
{{ .Values.externalPostgres.port }}
{{- end -}}
{{- end -}}

{{- define "oneuptime.postgres.backendUser" -}}
{{- if or (include "oneuptime.postgres.onCnpg" .) .Values.postgresql.enabled -}}
postgres
{{- else -}}
{{ .Values.externalPostgres.username }}
{{- end -}}
{{- end -}}

{{/*
Emit the backend Postgres password as a PGB_DB_PASSWORD env entry, sourced from
the same secret the app uses (auto-generated for the StatefulSet/CNPG, or the
externalPostgres password / existingSecret). Used by the pgbouncer pod to build
its userlist at startup.
*/}}
{{- define "oneuptime.postgres.backendPasswordEnv" -}}
- name: PGB_DB_PASSWORD
  {{- if include "oneuptime.postgres.onCnpg" . }}
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-postgresql-cnpg-superuser" .Release.Name }}
      key: password
  {{- else if .Values.postgresql.enabled }}
  {{- $pgExistingSecret := include "oneuptime.postgresql.existingSecretName" . }}
  valueFrom:
    secretKeyRef:
      {{- if $pgExistingSecret }}
      name: {{ $pgExistingSecret }}
      key: {{ include "oneuptime.postgresql.existingSecretPasswordKey" . }}
      {{- else }}
      name: {{ printf "%s-postgresql" .Release.Name }}
      key: postgres-password
      {{- end }}
  {{- else }}
  {{- $external := include "oneuptime.externalPasswordSecret" (dict "Path" "externalPostgres" "Config" .Values.externalPostgres "Secret" (printf "%s-external-postgres" .Release.Name)) }}
  {{- /*
    Without a password or a Secret of the user's, there is no key to read:
    <release>-external-postgres holds password only when
    externalPostgres.password is set, and the pods waited for it for ever.
  */}}
  {{- if not $external }}
  {{- fail "pgbouncer is on (pgbouncer.enabled, or the scale profile), but externalPostgres.password and externalPostgres.existingSecret.name are both empty: pgbouncer signs the app in to your PostgreSQL with its password, and its pods do not start without one. Set externalPostgres.password, or externalPostgres.existingSecret.name to a Secret that holds it." }}
  {{- end }}
  valueFrom:
    secretKeyRef:
      {{- $external | nindent 6 }}
  {{- end }}
{{- end -}}

{{/*
"true" when an image reference names a OneUptime release older than 18.5.0,
and nothing otherwise. From 18.5.0 OneUptime's processes wait for PostgreSQL,
Valkey and ClickHouse as they start, live and not ready (#12920). An older
one tries PostgreSQL four times, five seconds apart, and exits. The release
is the tag's, as oneuptime.imageReleaseVersion reads it ("18.3.0",
"v18.3.0", "enterprise-18.3.0"). A tag that names none ("release", "latest",
a digest alone, a build of your own) is taken for a current image.
Usage: {{`{{- if include "oneuptime.imagePredatesDatastoreWait" $image }}`}}
*/}}
{{- define "oneuptime.imagePredatesDatastoreWait" -}}
{{- $version := include "oneuptime.imageReleaseVersion" (toString .) -}}
{{- if and $version (semverCompare "<18.5.0-0" $version) -}}true{{- end -}}
{{- end -}}

{{/*
The init container that holds a runtime pod until PostgreSQL accepts
connections, for a pod whose image predates 18.5.0
(oneuptime.imagePredatesDatastoreWait), and nothing for any other: the app's,
the worker's, the critical worker's, the telemetry writer's, ingest's and the
ingress's, whose processes connect to PostgreSQL as they start.

Since 18.5.0 those processes wait for their datastores themselves (#12920),
and the pods need no init container. An older image's process exits when
PostgreSQL does not answer within about 15 seconds, and on a fresh install
the database is still pulling its image and initializing then, so each pod
restarted at least once. Older images run under a newer chart where a
registry publishes OneUptime's images releases behind it, as Iron Bank does
(IronBank/values.yaml), and where an upgrade keeps an earlier release's
image.tag (helm upgrade --reuse-values). The Iron Bank install check counts
restarts (HelmChart/Tests/suites/iron-bank-install.sh).

It waits for the backend, never the pooler, which accepts connections before
PostgreSQL does, and it never holds a pod for good:

  - A service mesh whose sidecar starts after the init containers (Istio's or
    Linkerd's, when they do not run it as a native sidecar) sends every
    connection they open to a proxy that is not running yet, so they reach
    nothing. When the Kubernetes API does not answer either, that is where
    this pod is, and it starts the process, which connects through the proxy
    once it runs.
  - After PG_WAIT_SECONDS it starts the process anyway, which tries again
    itself.

It runs the pod's own image, which has bash, so the node pulls nothing more,
under the security context of the pod's own container, with the resources
of the migrate Job's wait (migrate.waitForPostgres.resources).

  {{`{{- with include "oneuptime.postgres.runtimeWaitInitContainer" (dict "Root" $ "ServiceName" "app" "Own" $.Values.app.containerSecurityContext) }}`}}
  {{`initContainers:`}}
    {{`{{- . | nindent 8 }}`}}
  {{`{{- end }}`}}

Root is the chart's root context. ServiceName and ImageName are
oneuptime.image's; Own is the container's own security context, as
oneuptime.securityContext.container takes it.
*/}}
{{- define "oneuptime.postgres.runtimeWaitInitContainer" -}}
{{- $values := .Root.Values -}}
{{- if include "oneuptime.imagePredatesDatastoreWait" (include "oneuptime.image" (dict "Values" $values "ServiceName" .ServiceName "ImageName" .ImageName)) -}}
- name: wait-for-postgres
  image: {{ include "oneuptime.image" (dict "Values" $values "ServiceName" .ServiceName "ImageName" .ImageName) }}
  imagePullPolicy: {{ $values.image.pullPolicy }}
  {{- include "oneuptime.securityContext.container" (dict "Values" $values "Own" .Own "Indent" 2) }}
  {{- /* The migrate Job's wait-for-postgres resources: the same bash loop. */}}
  {{- with (($values.migrate).waitForPostgres).resources }}
  resources:
    {{- toYaml . | nindent 4 }}
  {{- end }}
  command:
    - bash
    - -c
    - |
      reachable() {
        (exec 3<>"/dev/tcp/$1/$2") 2>/dev/null
      }
      until reachable "$PGHOST" "$PGPORT"; do
        if [ -n "${KUBERNETES_SERVICE_HOST:-}" ] && ! reachable "$KUBERNETES_SERVICE_HOST" "${KUBERNETES_SERVICE_PORT:-443}"; then
          echo "Neither postgres at $PGHOST:$PGPORT nor the Kubernetes API answers: this pod's connections go through a proxy that starts after this container, such as a service mesh's sidecar. Starting the process, which connects through it."
          exit 0
        fi
        if [ "$SECONDS" -ge "$PG_WAIT_SECONDS" ]; then
          echo "postgres at $PGHOST:$PGPORT did not answer in $PG_WAIT_SECONDS s. Starting the process, which tries again itself."
          exit 0
        fi
        echo "waiting for postgres at $PGHOST:$PGPORT ..."
        sleep 3
      done
      echo "postgres reachable at $PGHOST:$PGPORT"
  env:
    - name: PGHOST
      value: {{ include "oneuptime.envValue" (include "oneuptime.postgres.backendHost" .Root) }}
    - name: PGPORT
      value: {{ include "oneuptime.postgres.backendPort" .Root | quote }}
    - name: PG_WAIT_SECONDS
      value: "300"
{{- end -}}
{{- end -}}

{{- define "oneuptime.env.common" }}
{{- /* The credentials set in the values, which the pods read from <release>-integrations (templates/_integrations.tpl, #12865). */}}
{{- $integrations := include "oneuptime.integrations.inline" $ | fromJson }}
{{- $isEnterpriseEdition := eq (default "community-edition" $.Values.image.type) "enterprise-edition" }}
{{- /* ssl.provision, or tls: letsEncrypt (templates/_exposure.tpl, #12868). */}}
{{- $provisionSSL := eq (include "oneuptime.ssl.provision" $) "true" -}}

{{- /*
IS_ENTERPRISE_EDITION is deprecated and never turns anything on. It is derived
from image.type, so it always agrees with the image (true on a Community image
would make the App refuse to start). What the App runs is decided by the image (image.type picks the
enterprise- tags, and the Enterprise image carries ONEUPTIME_EDITION=enterprise
itself), so the chart must never set ONEUPTIME_EDITION: an empty or wrong value
here would override the image's own marker.
*/}}
- name: IS_ENTERPRISE_EDITION
  value: {{ (ternary "true" "false" $isEnterpriseEdition) | squote }}
- name: MICROSOFT_TEAMS_APP_CLIENT_ID
  {{- if $.Values.microsoftTeamsApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.microsoftTeamsApp.existingSecret.name | quote }}
      key: {{ $.Values.microsoftTeamsApp.existingSecret.clientIdKey | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.microsoftTeamsApp.clientId }}
  {{- end }}
- name: MICROSOFT_TEAMS_APP_TENANT_ID
  {{- if $.Values.microsoftTeamsApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.microsoftTeamsApp.existingSecret.name | quote }}
      key: {{ $.Values.microsoftTeamsApp.existingSecret.tenantIdKey | quote }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.microsoftTeamsApp.tenantId }}
  {{- end }}
{{- /*
The Microsoft cloud the server's Microsoft Teams runs in, for the Teams bot and
the Teams meetings app alike: empty for the commercial cloud, or gcc, gcc-high
or dod. Not a secret: the Dashboard reads it too, for its links to Teams.
*/}}
- name: MICROSOFT_TEAMS_CLOUD
  value: {{ default "" $.Values.microsoftTeamsApp.cloud | quote }}

{{- if $.Values.openTelemetryExporter.endpoint }}
- name: OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT
  value: {{ include "oneuptime.envValue" $.Values.openTelemetryExporter.endpoint }}
{{- end }}
{{- $headersFromSecret := include "oneuptime.integrations.existingSecretRef" (dict "Secret" ($.Values.openTelemetryExporter).existingSecret "KeyOf" "headersKey" "Key" "headers") }}
{{- if $headersFromSecret }}
- name: OPENTELEMETRY_EXPORTER_OTLP_HEADERS
  {{- $headersFromSecret | nindent 2 }}
{{- else if $.Values.openTelemetryExporter.headers }}
- name: OPENTELEMETRY_EXPORTER_OTLP_HEADERS
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "OPENTELEMETRY_EXPORTER_OTLP_HEADERS" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.openTelemetryExporter.headers }}
  {{- end }}
{{- end }}
{{- /*
How OneUptime's own metrics are sent: the OTLP metric exporter reads the
variable itself, and without it sends running totals (cumulative). delta is
what a OneUptime project reads exactly (#6760). The probes and the global
Runner, which take their exporter settings from their own templates, get it
there.
*/}}
{{- if $.Values.openTelemetryExporter.metricsTemporality }}
- name: OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE
  value: {{ include "oneuptime.envValue" $.Values.openTelemetryExporter.metricsTemporality }}
{{- end }}
{{- /*
Which of OneUptime's own traces are sent (TraceSampling): unset, the code's
defaults - every request, job and cron run, one telemetry ingest request in
ten. 0 is a value, so the test is for a value at all, not a truthy one. The
probes and the global Runner get them in their own templates.
*/}}
{{- if not (kindIs "invalid" $.Values.openTelemetryExporter.tracesSampleRatio) }}
- name: OPENTELEMETRY_TRACES_SAMPLE_RATIO
  value: {{ include "oneuptime.envValue" $.Values.openTelemetryExporter.tracesSampleRatio }}
{{- end }}
{{- if not (kindIs "invalid" $.Values.openTelemetryExporter.ingestTracesSampleRatio) }}
- name: OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO
  value: {{ include "oneuptime.envValue" $.Values.openTelemetryExporter.ingestTracesSampleRatio }}
{{- end }}
{{- if $.Values.openTelemetryExporter.captureAiMessageContent }}
- name: OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT
  value: "true"
{{- end }}
{{- if $.Values.browserOpenTelemetryExporter.endpoint }}
- name: PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT
  value: {{ include "oneuptime.envValue" $.Values.browserOpenTelemetryExporter.endpoint }}
{{- end }}
{{- if $.Values.browserOpenTelemetryExporter.browserIngestionKey }}
- name: PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_BROWSER_INGESTION_KEY
  value: {{ include "oneuptime.envValue" $.Values.browserOpenTelemetryExporter.browserIngestionKey }}
{{- end }}
- name: SLACK_APP_CLIENT_ID
  {{- if $.Values.slackApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.slackApp.existingSecret.name }}
      key: {{ $.Values.slackApp.existingSecret.clientIdKey }}
  {{- else }}
  value: {{ $.Values.slackApp.clientId | quote }}
  {{- end }}
{{- /*
The public client ids of the apps behind the one-click Connect of a video
call provider. The Dashboard offers it for a provider whose id is set
(FRONTEND_ENV_ALLOW_LIST); their secrets are in oneuptime.env.runtime.
*/}}
- name: ZOOM_APP_CLIENT_ID
  {{- if $.Values.zoomApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.zoomApp.existingSecret.name | quote }}
      key: {{ $.Values.zoomApp.existingSecret.clientIdKey | quote }}
  {{- else }}
  value: {{ default "" $.Values.zoomApp.clientId | quote }}
  {{- end }}
- name: GOOGLE_MEET_APP_CLIENT_ID
  {{- if $.Values.googleMeetApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.googleMeetApp.existingSecret.name | quote }}
      key: {{ $.Values.googleMeetApp.existingSecret.clientIdKey | quote }}
  {{- else }}
  value: {{ default "" $.Values.googleMeetApp.clientId | quote }}
  {{- end }}
- name: MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID
  {{- if $.Values.microsoftTeamsMeetingsApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.microsoftTeamsMeetingsApp.existingSecret.name | quote }}
      key: {{ $.Values.microsoftTeamsMeetingsApp.existingSecret.clientIdKey | quote }}
  {{- else }}
  value: {{ default "" $.Values.microsoftTeamsMeetingsApp.clientId | quote }}
  {{- end }}
{{- /*
Sign in with Microsoft: the public client id. The sign-in page offers the
button when it is set; the secret is in oneuptime.env.runtime.
*/}}
- name: MICROSOFT_SIGN_IN_CLIENT_ID
  {{- if ($.Values.microsoftSignInApp).existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.microsoftSignInApp.existingSecret.name | quote }}
      key: {{ $.Values.microsoftSignInApp.existingSecret.clientIdKey | quote }}
  {{- else }}
  value: {{ default "" ($.Values.microsoftSignInApp).clientId | quote }}
  {{- end }}
{{- /*
Continue with Google: the public client id. The sign-in and sign-up pages offer
the button when it is set; the secret is in oneuptime.env.runtime.
*/}}
- name: GOOGLE_SIGN_IN_CLIENT_ID
  {{- if ($.Values.googleSignInApp).existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.googleSignInApp.existingSecret.name | quote }}
      key: {{ $.Values.googleSignInApp.existingSecret.clientIdKey | quote }}
  {{- else }}
  value: {{ default "" ($.Values.googleSignInApp).clientId | quote }}
  {{- end }}
- name: GITHUB_APP_ID
  value: {{ $.Values.gitHubApp.id | quote }}
- name: GITHUB_APP_NAME
  value: {{ $.Values.gitHubApp.name | quote }}
- name: GITHUB_APP_CLIENT_ID
  value: {{ $.Values.gitHubApp.clientId | quote }}
{{- include "oneuptime.validateHost" $ }}
{{- include "oneuptime.validateDatastores" $ }}
{{- include "oneuptime.validateExposure" $ }}
- name: HOST
  value: {{ include "oneuptime.envValue" $.Values.host }}
- name: PROVISION_SSL
  value: {{ ternary "true" "false" $provisionSSL | quote }}
{{- with include "oneuptime.ownCertificate.secret" $ }}
{{- /* Your own certificate for host, which the gateway serves from ssl.certificate.existingSecret: the app orders none for host (templates/_own-certificate.tpl, #12971). */}}
- name: SSL_CERTIFICATE_FILE
  value: {{ printf "%s/tls.crt" (include "oneuptime.ownCertificate.mountPath" $) | quote }}
{{- end }}
- name: STATUS_PAGE_CNAME_RECORD
  value: {{ include "oneuptime.envValue" $.Values.statusPage.cnameRecord }}
- name: DASHBOARD_CNAME_RECORD
  value: {{ include "oneuptime.envValue" $.Values.dashboard.cnameRecord }}
- name: ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN
  value: {{ $.Values.billing.allowedActiveMonitorCountInFreePlan | quote }}
- name: WATCHED_TABLES_INCLUDED_PER_PROJECT
  value: {{ $.Values.billing.watchedTables.includedPerProject | quote }}
- name: WATCHED_TABLE_PRICE_IN_USD
  value: {{ $.Values.billing.watchedTables.pricePerTableInUSD | quote }}
- name: WATCHED_TABLE_VOLUME_THRESHOLD
  value: {{ $.Values.billing.watchedTables.volumeThreshold | quote }}
- name: WATCHED_TABLE_VOLUME_PRICE_IN_USD
  value: {{ $.Values.billing.watchedTables.volumePricePerTableInUSD | quote }}
- name: WATCHED_TABLE_STRIPE_PRICE_ID
  value: {{ $.Values.billing.watchedTables.stripePriceId | default "" | quote }}
{{- /*
The service's own LOG_LEVEL (app.logLevel, worker.logLevel and the like, which
its template passes as LogLevel), or the chart-wide logLevel (#12835). One
LOG_LEVEL entry either way: where the pod's merged extraEnv (ExtraEnv) sets
LOG_LEVEL, the way to give one service its own level before those values,
the chart writes none, and extraEnv's wins as it always did (#13019). The
notes and OneUptime Health say so where it hides the level these values give
(oneuptime.logLevel.inExtraEnv).
*/}}
{{- if not (has "LOG_LEVEL" (include "oneuptime.extraEnvNames" (dict "ExtraEnv" .ExtraEnv) | fromJson).names) }}
- name: LOG_LEVEL
  value: {{ include "oneuptime.envValue" (.LogLevel | default $.Values.logLevel) }}
{{- end }}
- name: LOG_FORMAT
  value: {{ include "oneuptime.envValue" $.Values.logFormat }}
- name: HTTP_PROTOCOL
  value: {{ include "oneuptime.envValue" (include "oneuptime.httpProtocol" $) }}
- name: NODE_ENV
  value: {{ include "oneuptime.envValue" $.Values.nodeEnvironment }}
{{- /* The server runs as development or test from ENVIRONMENT, not NODE_ENV (IsDevelopment and IsTest, Common/Server/EnvironmentConfig.ts), as Docker Compose sets both from config.env's ENVIRONMENT (#13036). */}}
- name: ENVIRONMENT
  value: {{ include "oneuptime.envValue" $.Values.nodeEnvironment }}
{{- if $.Values.ssl.skipVerification }}
- name: NODE_TLS_REJECT_UNAUTHORIZED
  value: "0"
{{- end }}
- name: BILLING_ENABLED
  value: {{ $.Values.billing.enabled | squote }}
- name: BILLING_PUBLIC_KEY
  value: {{ include "oneuptime.envValue" $.Values.billing.publicKey }}
- name: SUBSCRIPTION_PLAN_BASIC
  value: {{ include "oneuptime.envValue" $.Values.subscriptionPlan.basic }}
- name: SUBSCRIPTION_PLAN_GROWTH
  value: {{ include "oneuptime.envValue" $.Values.subscriptionPlan.growth }}
- name: SUBSCRIPTION_PLAN_SCALE
  value: {{ include "oneuptime.envValue" $.Values.subscriptionPlan.scale }}
- name: SUBSCRIPTION_PLAN_ENTERPRISE
  value: {{ include "oneuptime.envValue" $.Values.subscriptionPlan.enterprise }}
- name: ANALYTICS_KEY
  value: {{ include "oneuptime.envValue" $.Values.analytics.key }}
- name: ANALYTICS_HOST
  value: {{ include "oneuptime.envValue" $.Values.analytics.host }}
- name: MARKETING_WEBHOOK_URL
  value: {{ default "" ((($.Values.marketing).webhook).url) | quote }}
{{- /*
  The marketing webhook's secret, the Google Analytics API secret and the
  inbound email webhook's secret: from their existingSecret, else from
  <release>-integrations when set (#12865). Not for the nginx gateway
  (WithoutIntegrations), which reads none of them.
*/}}
{{- if not $.WithoutIntegrations }}
- name: MARKETING_WEBHOOK_SECRET
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" (($.Values.marketing).webhook).existingSecret "KeyOf" "secretKey" "Key" "secret") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "MARKETING_WEBHOOK_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ((($.Values.marketing).webhook).secret) | quote }}
  {{- end }}
  {{- end }}
{{- end }}
{{- $googleTagManagerEnabled := ((($.Values.analytics).googleTagManager).enabled) }}
- name: GOOGLE_TAG_MANAGER_ENABLED
  value: {{ if kindIs "invalid" $googleTagManagerEnabled }}"true"{{ else }}{{ ternary "true" "false" $googleTagManagerEnabled | quote }}{{ end }}
{{- if not $.WithoutIntegrations }}
- name: GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" (($.Values.analytics).googleAnalytics).existingSecret "KeyOf" "measurementProtocolApiSecretKey" "Key" "measurementProtocolApiSecret") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ((($.Values.analytics).googleAnalytics).measurementProtocolApiSecret) | quote }}
  {{- end }}
  {{- end }}
{{- end }}
- name: CAPTCHA_ENABLED
  value: {{ ternary "true" "false" (default false $.Values.captcha.enabled) | quote }}
- name: CAPTCHA_SITE_KEY
  value: {{ default "" $.Values.captcha.siteKey | quote }}
# Outbound webhook egress policy. Off by default and instance-wide; there is no
# per-project setting. See values.yaml for the full explanation.
- name: ALLOW_PRIVATE_NETWORK_WEBHOOKS
  value: {{ ternary "true" "false" (default false (($.Values.webhooks).allowPrivateNetwork)) | quote }}
- name: PRIVATE_NETWORK_WEBHOOK_ALLOWLIST
  value: {{ default "" (($.Values.webhooks).privateNetworkAllowlist) | quote }}
# Egress policy for everything that is not a webhook (data sources, LLM
# providers, SMTP, OIDC, runbook HTTP steps). Off by default, so private ranges
# stay reachable on a self-hosted install. See values.yaml.
- name: DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES
  value: {{ ternary "true" "false" (default false (($.Values.outboundConnections).blockPrivateNetwork)) | quote }}
- name: VAPID_PUBLIC_KEY
  value: {{ include "oneuptime.envValue" $.Values.vapid.publicKey }}
- name: VAPID_SUBJECT
  value: {{ include "oneuptime.envValue" $.Values.vapid.subject }}
- name: INBOUND_EMAIL_PROVIDER
  value: {{ default "SendGrid" $.Values.inboundEmail.provider | quote }}
- name: INBOUND_EMAIL_DOMAIN
  value: {{ default "" $.Values.inboundEmail.domain | quote }}
{{- if not $.WithoutIntegrations }}
- name: INBOUND_EMAIL_WEBHOOK_SECRET
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" $.Values.inboundEmail.existingSecret "KeyOf" "webhookSecretKey" "Key" "webhookSecret") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "INBOUND_EMAIL_WEBHOOK_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.inboundEmail.webhookSecret | quote }}
  {{- end }}
  {{- end }}
{{- end }}
- name: SERVER_HOME_HOSTNAME
  value: {{ $.Release.Name }}-home.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
- name: SERVER_APP_HOSTNAME
  value: {{ $.Release.Name }}-app.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
- name: APP_PORT
  value: {{ $.Values.app.ports.http | squote }}
- name: HOME_PORT
  value: {{ $.Values.home.ports.http | squote }}
- name: WORKER_CONCURRENCY
  value: {{ .WorkerConcurrency | default $.Values.app.workerConcurrency | default 100 | squote }}
# Ack mode for telemetry ClickHouse inserts. Default true = an ack waits for
# ClickHouse to write its async-insert buffer to disk, so an ack means the
# rows are stored and a write that fails is retried. false = fire-and-forget
# (acks mean "accepted into the async-insert buffer"). Only an explicit false
# turns it off: `default` would read false as unset.
- name: TELEMETRY_WAIT_FOR_ASYNC_INSERT
  value: {{ ternary "false" "true" (eq (toString $.Values.telemetryWaitForAsyncInsert) "false") | quote }}
- name: IP_WHITELIST
  value: {{ default "" $.Values.ipWhitelist | quote }}
{{- /* The server's startup seeds the provider, with its API key: the nginx gateway (WithoutIntegrations) runs no such startup (#12865). */}}
{{- if not $.WithoutIntegrations }}
{{- include "oneuptime.env.globalLlmProvider" $ }}
{{- end }}
{{- include "oneuptime.env.globalRunner" $ }}
{{- end }}

{{/*
The bundled global Runner's key, for the server's pods (see
templates/global-runner.yaml): the App keeps the global Runner's row from it on
every boot (App/FeatureSet/Workers/StartupMigrations/SeedBundledGlobalRunner),
the migrate Job included, which runs the same startup migrations. Emitted only
while globalRunner.enabled: without it - or with globalRunner.replicaCount 0 -
the next boot removes the row, so no project lists a global Runner nobody runs.
*/}}
{{- define "oneuptime.env.globalRunner" }}
{{- if (($.Values.globalRunner).enabled) }}
- name: GLOBAL_RUNNER_KEY
  {{- include "oneuptime.globalRunnerKeyValue" $ | nindent 2 }}
- name: GLOBAL_RUNNER_REPLICAS
  value: {{ $.Values.globalRunner.replicaCount | squote }}
{{- end }}
{{- end }}

{{/*
Where the bundled global Runner's key comes from, as an env var's value: the
literal globalRunner.key, a Secret the user manages
(globalRunner.existingSecret), or the release Secret's global-runner-key,
which templates/secrets.yaml generates once and keeps. The literal key is kept
in the release Secret too, and read from there, so that no pod spec holds it
(oneuptime.releaseKeys.inline, #12865); it is kept without the whitespace
around it, as oneuptime.envValue wrote it: the server trims GLOBAL_RUNNER_KEY
before it keeps the Runner's row, so a key read from a file with its final
newline left the Runner presenting a key the server refused (#7337).
*/}}
{{- define "oneuptime.globalRunnerKeyValue" }}
{{- if $.Values.globalRunner.key }}
valueFrom:
  secretKeyRef:
    name: {{ include "oneuptime.releaseKeys.secretName" $ }}
    key: global-runner-key
{{- else if (($.Values.globalRunner.existingSecret).name) }}
valueFrom:
  secretKeyRef:
    name: {{ ($.Values.globalRunner.existingSecret).name }}
    key: {{ ($.Values.globalRunner.existingSecret).passwordKey }}
{{- else }}
valueFrom:
  secretKeyRef:
    name: {{ printf "%s-%s" $.Release.Name "secrets" }}
    key: global-runner-key
{{- end }}
{{- end }}

{{/*
Env vars that declaratively seed a Global LLM Provider at startup (see
App/FeatureSet/Workers/StartupMigrations). Emitted when the bundled vLLM is
enabled and vllm.globalProvider.enabled is true; when the vars are absent,
the next boot removes the seeded provider row. The provider type is
"OpenAICompatible" — vLLM speaks the OpenAI API but is keyless by default — so
GLOBAL_LLM_PROVIDER_API_KEY is rendered only when an API key is configured.
*/}}
{{- define "oneuptime.env.globalLlmProvider" }}
{{- if and $.Values.vllm.enabled $.Values.vllm.globalProvider.enabled }}
- name: GLOBAL_LLM_PROVIDER_NAME
  value: {{ $.Values.vllm.globalProvider.name | quote }}
- name: GLOBAL_LLM_PROVIDER_DESCRIPTION
  value: {{ default "Automatically registered by the OneUptime Helm chart (vllm.globalProvider)." $.Values.vllm.globalProvider.description | quote }}
- name: GLOBAL_LLM_PROVIDER_TYPE
  value: "OpenAICompatible"
- name: GLOBAL_LLM_PROVIDER_BASE_URL
  value: http://{{ $.Release.Name }}-vllm.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}:{{ $.Values.vllm.ports.http }}/v1
- name: GLOBAL_LLM_PROVIDER_MODEL_NAME
  value: {{ if $.Values.vllm.servedModelName }}{{ $.Values.vllm.servedModelName | quote }}{{ else }}{{ $.Values.vllm.model | quote }}{{ end }}
{{- if $.Values.vllm.existingApiKeySecret.name }}
- name: GLOBAL_LLM_PROVIDER_API_KEY
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.vllm.existingApiKeySecret.name }}
      key: {{ required "vllm.existingApiKeySecret.key is required when vllm.existingApiKeySecret.name is set" $.Values.vllm.existingApiKeySecret.key }}
{{- else if $.Values.vllm.apiKey }}
- name: GLOBAL_LLM_PROVIDER_API_KEY
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-%s" $.Release.Name "vllm" }}
      key: api-key
      # optional: the chart-managed vllm Secret is a regular release resource,
      # applied AFTER pre-upgrade hooks. Without this, the first upgrade that
      # introduces vllm.apiKey with migrate.hook=true would deadlock (the hook
      # Job pod stuck in CreateContainerConfigError referencing a Secret the
      # failed upgrade never applies). If the Secret is missing, the hook Job
      # seeds the provider without a key and the every-boot sync on the
      # runtime pods re-seeds the real key once the Secret exists.
      optional: true
{{- end }}
{{- end }}
{{- end }}

{{- /*
  oneuptimeSecret, registerProbeKey and encryptionSecret set in the values are
  read from the release Secret, which holds them trimmed, as oneuptime.envValue
  trims them, so that no pod spec holds them (oneuptime.releaseKeys.inline,
  #12865).
*/}}
{{- define "oneuptime.env.oneuptimeSecret" }}
- name: ONEUPTIME_SECRET
  {{- if $.Values.oneuptimeSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ include "oneuptime.releaseKeys.secretName" $ }}
      key: oneuptime-secret
  {{- else }}
  {{- if ((($.Values.externalSecrets).oneuptimeSecret).existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ ((($.Values.externalSecrets).oneuptimeSecret).existingSecret).name }}
      key: {{ ((($.Values.externalSecrets).oneuptimeSecret).existingSecret).passwordKey }}
  {{- else }}
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-%s" $.Release.Name "secrets"  }}
      key: oneuptime-secret
  {{- end }}
  {{- end }}
{{- end }}

{{- /*
  The chart's own pods that present the cluster key beside OneUptime's -
  helm test, the doctor CronJob and the CloudNativePG backup report - read it
  as OneUptime's pods do (#13114): from the file ONEUPTIME_SECRET_FILE names
  when the top-level extraEnv sets it (#12881), which the top-level
  extraVolumes and extraVolumeMounts put there.

  They get that entry of extraEnv, and of extraVolumeMounts only the mounts
  that hold the file - at its path, or at a folder above it - with the
  extraVolumes those name. Not the others: a disk another pod holds, or a
  mount at a path the pod has its own. When the entry takes the path from
  valueFrom, which the chart cannot read, every mount and volume. Each is
  empty when extraEnv sets no ONEUPTIME_SECRET_FILE, or a blank one, which
  OneUptime ignores: those pods then mount nothing more. Called with the root
  context.
*/}}
{{- define "oneuptime.keyFile.env" -}}
{{- $entries := list -}}
{{- range (.Values.extraEnv | default list) -}}
{{- if and (kindIs "map" .) (eq (toString .name) "ONEUPTIME_SECRET_FILE") -}}
{{- $entries = append $entries . -}}
{{- end -}}
{{- end -}}
{{- if $entries -}}
{{- toYaml $entries -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.keyFile.volumeMounts" -}}
{{- /* The entry Kubernetes uses: the last of that name. */ -}}
{{- $entry := dict -}}
{{- range (include "oneuptime.keyFile.env" . | fromYamlArray) -}}
{{- $entry = . -}}
{{- end -}}
{{- $path := trim (toString ($entry.value | default "")) -}}
{{- $mounts := list -}}
{{- range (.Values.extraVolumeMounts | default list) -}}
{{- $at := trimSuffix "/" (toString (.mountPath | default "")) -}}
{{- if or $entry.valueFrom (and $path $at (or (eq $path $at) (hasPrefix (printf "%s/" $at) $path))) -}}
{{- $mounts = append $mounts . -}}
{{- end -}}
{{- end -}}
{{- if $mounts -}}
{{- toYaml $mounts -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.keyFile.volumes" -}}
{{- $names := dict -}}
{{- range (include "oneuptime.keyFile.volumeMounts" . | fromYamlArray) -}}
{{- $_ := set $names (toString .name) true -}}
{{- end -}}
{{- $volumes := list -}}
{{- range (.Values.extraVolumes | default list) -}}
{{- if hasKey $names (toString .name) -}}
{{- $volumes = append $volumes . -}}
{{- end -}}
{{- end -}}
{{- if $volumes -}}
{{- toYaml $volumes -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.env.registerProbeKey" }}
- name: REGISTER_PROBE_KEY
  {{- if $.Values.registerProbeKey }}
  valueFrom:
    secretKeyRef:
      name: {{ include "oneuptime.releaseKeys.secretName" $ }}
      key: register-probe-key
  {{- else }}
  {{- if ((($.Values.externalSecrets).registerProbeKey).existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ ((($.Values.externalSecrets).registerProbeKey).existingSecret).name }}
      key: {{ ((($.Values.externalSecrets).registerProbeKey).existingSecret).passwordKey }}
  {{- else }}
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-%s" $.Release.Name "secrets"  }}
      key: register-probe-key
  {{- end }}
  {{- end }}
{{- end }}

{{/*
The Secret the operator keeps the VAPID private key (web push) in,
vapid.existingSecret.name, or nothing when the key comes from vapid.privateKey
or is not set. Every pod given VAPID_PRIVATE_KEY (oneuptime.env.runtime) then
reads it from that Secret, and the chart writes the key nowhere: not as a plain
value, not into a Secret of its own.

Setting both is refused rather than resolved, as the Kubernetes agent chart
refuses oneuptime.apiKey next to oneuptime.existingSecretName: a Secret of your
own is there to keep the key out of the release's values, and a key left in
privateKey would stay in every revision Helm stores. The name is trimmed, as
kubectl would have created the Secret, and read through parentheses, so values
from before vapid.existingSecret (helm upgrade --reuse-values) still render.
*/}}
{{- define "oneuptime.vapid.existingSecretName" -}}
{{- $vapid := .Values.vapid | default dict -}}
{{- $existing := trim (toString (default "" ($vapid.existingSecret).name)) -}}
{{- if and $existing (trim (toString (default "" $vapid.privateKey))) -}}
{{- fail (printf "vapid.privateKey and vapid.existingSecret.name are both set. Set one of them: to read the VAPID private key from the Secret %s, clear privateKey (--set vapid.privateKey=\"\")." $existing) -}}
{{- end -}}
{{- $existing -}}
{{- end }}

{{/*
The key of that Secret that holds the private key: vapid.existingSecret.privateKeyKey,
or privateKey - the name `npx web-push generate-vapid-keys --json` gives it - when
that is empty.
*/}}
{{- define "oneuptime.vapid.privateKeyKey" -}}
{{- $vapid := .Values.vapid | default dict -}}
{{- trim (toString (default "" ($vapid.existingSecret).privateKeyKey)) | default "privateKey" -}}
{{- end }}

{{/*
postgresql.auth.existingSecret.name, or nothing when the bundled PostgreSQL
password comes from postgresql.auth.postgresPassword / chart-generated Secret.
Refuses setting both an inline password and existingSecret.name so secrets
never linger in plain text in Helm release values.
*/}}
{{- define "oneuptime.postgresql.existingSecretName" -}}
{{- $auth := (.Values.postgresql | default dict).auth | default dict -}}
{{- $existing := trim (toString (default "" ($auth.existingSecret).name)) -}}
{{- $inline := trim (toString (default "" ($auth.postgresPassword | default $auth.password))) -}}
{{- if and $existing $inline -}}
{{- fail (printf "postgresql.auth.postgresPassword and postgresql.auth.existingSecret.name are both set. Set one of them: to read the PostgreSQL password from the Secret %s, clear postgresPassword (--set postgresql.auth.postgresPassword=\"\")." $existing) -}}
{{- end -}}
{{- $existing -}}
{{- end }}

{{- define "oneuptime.postgresql.existingSecretPasswordKey" -}}
{{- $auth := (.Values.postgresql | default dict).auth | default dict -}}
{{- trim (toString (default "" ($auth.existingSecret).passwordKey)) | default "postgres-password" -}}
{{- end }}

{{/*
The Secret and key DATABASE_PASSWORD comes from (oneuptime.env.runtime), as
YAML with `name` and `key`, or nothing when it comes from no Secret. Same
choice as DATABASE_PASSWORD's: for your own PostgreSQL,
oneuptime.externalPasswordSecret's (templates/_datastores.tpl), which refuses
externalPostgres.password and externalPostgres.existingSecret together.
*/}}
{{- define "oneuptime.postgres.passwordSecret" -}}
{{- if include "oneuptime.postgres.onCnpg" . -}}
name: {{ printf "%s-postgresql-cnpg-superuser" .Release.Name }}
key: password
{{- else if .Values.postgresql.enabled -}}
{{- $pgExistingSecret := include "oneuptime.postgresql.existingSecretName" . -}}
{{- if $pgExistingSecret }}
name: {{ $pgExistingSecret }}
key: {{ include "oneuptime.postgresql.existingSecretPasswordKey" . }}
{{- else }}
name: {{ printf "%s-postgresql" .Release.Name }}
key: postgres-password
{{- end }}
{{- else -}}
{{- include "oneuptime.externalPasswordSecret" (dict "Path" "externalPostgres" "Config" .Values.externalPostgres "Secret" (printf "%s-external-postgres" .Release.Name)) -}}
{{- end -}}
{{- end }}

{{/*
DATABASE_PASSWORD's Secret, mounted as a file for the pods that connect to
PostgreSQL: the app, worker, telemetry-writer, ingest and nginx pods. The kubelet
keeps a Secret's files current when the Secret changes (unless it is mounted
with subPath, which this is not), and OneUptime reads the file for every new
connection (DATABASE_PASSWORD_FILE), so a rotated password reaches running
pods without a restart. An environment variable keeps the value the
container started with.

passwordFile.volume goes under the pod's volumes, passwordFile.volumeMount
under the container's volumeMounts, and the container's oneuptime.env.runtime
gets "PostgresPasswordFile" true. All three render nothing when the password
comes from no Secret.
*/}}
{{- define "oneuptime.postgres.passwordFile.path" -}}
/etc/oneuptime/postgres/password
{{- end }}

{{- define "oneuptime.postgres.passwordFile.volume" -}}
{{- $secret := include "oneuptime.postgres.passwordSecret" . | fromYaml -}}
{{- if $secret.name -}}
- name: oneuptime-postgres-password
  secret:
    secretName: {{ $secret.name }}
    items:
      - key: {{ $secret.key }}
        path: {{ base (include "oneuptime.postgres.passwordFile.path" .) }}
{{- end -}}
{{- end }}

{{- define "oneuptime.postgres.passwordFile.volumeMount" -}}
{{- $secret := include "oneuptime.postgres.passwordSecret" . | fromYaml -}}
{{- if $secret.name -}}
- name: oneuptime-postgres-password
  mountPath: {{ dir (include "oneuptime.postgres.passwordFile.path" .) }}
  readOnly: true
{{- end -}}
{{- end }}

{{/*
Declarative offline Enterprise license token mounted from a Kubernetes Secret
(ENTERPRISE_LICENSE_TOKEN_FILE). OneUptime re-reads the file on its 60-second
cache refresh cycle so Secret rotations update all replicas with zero pod
restarts. All helpers render nothing when enterpriseLicense.offlineToken.existingSecret.name
is empty.
*/}}
{{- define "oneuptime.enterpriseLicense.offlineToken.secret" -}}
{{- $license := .Values.enterpriseLicense | default dict -}}
{{- $offline := $license.offlineToken | default dict -}}
{{- $existing := $offline.existingSecret | default dict -}}
{{- $name := trim (toString (default "" $existing.name)) -}}
{{- if $name -}}
name: {{ $name | quote }}
key: {{ trim (toString (default "" $existing.key)) | default "token" | quote }}
{{- end -}}
{{- end }}

{{- define "oneuptime.enterpriseLicense.offlineToken.path" -}}
/etc/oneuptime/license/token
{{- end }}

{{- define "oneuptime.enterpriseLicense.offlineToken.volume" -}}
{{- $secret := include "oneuptime.enterpriseLicense.offlineToken.secret" . | fromYaml -}}
{{- if $secret.name -}}
- name: oneuptime-enterprise-license-token
  secret:
    secretName: {{ $secret.name }}
    items:
      - key: {{ $secret.key }}
        path: {{ base (include "oneuptime.enterpriseLicense.offlineToken.path" .) }}
{{- end -}}
{{- end }}

{{- define "oneuptime.enterpriseLicense.offlineToken.volumeMount" -}}
{{- $secret := include "oneuptime.enterpriseLicense.offlineToken.secret" . | fromYaml -}}
{{- if $secret.name -}}
- name: oneuptime-enterprise-license-token
  mountPath: {{ dir (include "oneuptime.enterpriseLicense.offlineToken.path" .) }}
  readOnly: true
{{- end -}}
{{- end }}

{{/*
letsEncrypt.existingSecret.name, or nothing when letsEncrypt.accountKey is set
inline (or left empty). Refuses setting both so the account private key stays
out of plain-text Helm values and GitOps repositories.
*/}}
{{- define "oneuptime.letsEncrypt.existingSecretName" -}}
{{- $le := .Values.letsEncrypt | default dict -}}
{{- $existing := trim (toString (default "" ($le.existingSecret).name)) -}}
{{- if and $existing (trim (toString (default "" $le.accountKey))) -}}
{{- fail (printf "letsEncrypt.accountKey and letsEncrypt.existingSecret.name are both set. Set one of them: to read the Let's Encrypt account key from the Secret %s, clear accountKey (--set letsEncrypt.accountKey=\"\")." $existing) -}}
{{- end -}}
{{- $existing -}}
{{- end }}

{{- define "oneuptime.letsEncrypt.accountKeyKey" -}}
{{- $le := .Values.letsEncrypt | default dict -}}
{{- trim (toString (default "" ($le.existingSecret).accountKeyKey)) | default "accountKey" -}}
{{- end }}

{{/*
The server's own Twilio account, set by twilio in the values (#7515): handed
to every workload that runs the server's env helper as the GLOBAL_TWILIO_
variables, which packages/Common/Types/CallAndSMS/ServerTwilioEnvironment.ts
reads. Once GLOBAL_TWILIO_ACCOUNT_SID is set, the account is the one they
describe, and the one saved in the Admin Dashboard is not used.

They are rendered only when twilio.accountSid is set: an install that leaves
the block empty renders exactly as before, and hides no GLOBAL_TWILIO_
variable an operator sets with extraEnv. The auth token comes from
twilio.authToken, or from the Secret twilio.existingSecret names, under
authToken unless authTokenKey names another key.

Refused rather than rendered, each saying what to change:
  - another twilio value without accountSid, which nothing would read;
  - accountSid with neither authToken nor existingSecret.name: Twilio refuses
    the account without its auth token;
  - authToken and existingSecret.name together, as vapid.privateKey and
    vapid.existingSecret are: the Secret is there to keep the token out of
    the values Helm stores with every revision.
Whether the numbers are phone numbers, and are the ones what the account is
used for needs, the app says - in its log, in Admin Dashboard > Settings >
Call and SMS and in the server's sending status - and the account sends
nothing until they are. Values are read through parentheses and defaults, so
values from before twilio existed (helm upgrade --reuse-values) still render.

twilio.callVoice, the voice the server's calls speak with (#11064), is a
setting of its own, not one of the account's: rendered as
GLOBAL_TWILIO_CALL_VOICE whenever it is set, with twilio.accountSid or
without it - the voice applies whoever sets the account, the values or the
Admin Dashboard - and never refused for an empty accountSid. Left empty, it
renders nothing, as before, and the voice is chosen in the Admin Dashboard.
Only a voice OneUptime offers gets through: values.schema.json lists them,
as packages/Common/Types/Call/CallVoice.ts writes them.

twilio.letProjectsChooseCallVoice, whether each project chooses the voice of
its own calls through the account (#11462), is a setting of its own too:
rendered as GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE whenever it is true
or false - false included, which says no as surely as true says yes - with
twilio.accountSid or without it, and never counted among the values nothing
reads - and so is "true" or "false" quoted, as a values file may write it.
Left empty, it renders nothing, and the switch is flipped in the Admin
Dashboard. It is read as it is, never through default, which would take false
for empty. values.schema.json takes only those or nothing, so a typo is
refused at install rather than read by the server as no.
*/}}
{{- define "oneuptime.env.twilio" }}
{{- $twilio := .Values.twilio | default dict }}
{{- $existing := $twilio.existingSecret | default dict }}
{{- $accountSid := trim (toString (default "" $twilio.accountSid)) }}
{{- $authToken := trim (toString (default "" $twilio.authToken)) }}
{{- $secretName := trim (toString (default "" $existing.name)) }}
{{- $secretKey := trim (toString (default "" $existing.authTokenKey)) | default "authToken" }}
{{- if not $accountSid }}
{{- $unread := list }}
{{- range $key := list "authToken" "usedFor" "primaryPhoneNumber" "secondaryPhoneNumbers" "smsPhoneNumbers" }}
{{- if trim (toString (default "" (index $twilio $key))) }}
{{- $unread = append $unread (printf "twilio.%s" $key) }}
{{- end }}
{{- end }}
{{- if $secretName }}
{{- $unread = append $unread "twilio.existingSecret.name" }}
{{- end }}
{{- if $unread }}
{{- fail (printf "twilio.accountSid is empty, so OneUptime reads none of the other twilio values, and these are set: %s. Set twilio.accountSid to send through that Twilio account, or clear them to set the account up in the Admin Dashboard." (join ", " $unread)) }}
{{- end }}
{{- else }}
{{- if and (not $authToken) (not $secretName) }}
{{- fail "twilio.accountSid is set, but twilio.authToken and twilio.existingSecret.name are empty: Twilio refuses the account without its auth token. Set twilio.authToken, or name the Secret that holds it in twilio.existingSecret.name." }}
{{- end }}
{{- if and $authToken $secretName }}
{{- fail (printf "twilio.authToken and twilio.existingSecret.name are both set. Set one of them: to read the Twilio auth token from the Secret %s, clear authToken (--set twilio.authToken=\"\")." $secretName) }}
{{- end }}

- name: GLOBAL_TWILIO_ACCOUNT_SID
  value: {{ include "oneuptime.envValue" $twilio.accountSid }}

- name: GLOBAL_TWILIO_AUTH_TOKEN
  {{- if $secretName }}
  valueFrom:
    secretKeyRef:
      name: {{ $secretName | quote }}
      key: {{ $secretKey | quote }}
  {{- else }}
  {{- /* From <release>-integrations when set (#12865). */}}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Values" .Values "Release" .Release "Name" "GLOBAL_TWILIO_AUTH_TOKEN" "Optional" .IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $twilio.authToken }}
  {{- end }}
  {{- end }}

- name: GLOBAL_TWILIO_USED_FOR
  value: {{ include "oneuptime.envValue" $twilio.usedFor }}

- name: GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER
  value: {{ include "oneuptime.envValue" $twilio.primaryPhoneNumber }}

- name: GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS
  value: {{ include "oneuptime.envValue" $twilio.secondaryPhoneNumbers }}

- name: GLOBAL_TWILIO_SMS_PHONE_NUMBERS
  value: {{ include "oneuptime.envValue" $twilio.smsPhoneNumbers }}
{{- end }}
{{- $callVoice := trim (toString (default "" $twilio.callVoice)) }}
{{- if $callVoice }}

- name: GLOBAL_TWILIO_CALL_VOICE
  value: {{ include "oneuptime.envValue" $twilio.callVoice }}
{{- end }}
{{- $letProjectsChooseCallVoice := $twilio.letProjectsChooseCallVoice }}
{{- if or (kindIs "bool" $letProjectsChooseCallVoice) (has (toString $letProjectsChooseCallVoice) (list "true" "false")) }}

- name: GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE
  value: {{ include "oneuptime.envValue" $twilio.letProjectsChooseCallVoice }}
{{- end }}
{{- end }}

{{/*
Independent global SMS and Voice Call provider overrides (mix-and-match).
Rendered only when smsProvider.provider or callProvider.provider is set, so
existing releases without them render identically. Secrets come from
existingSecret or <release>-integrations Secret (never inline in pod specs).
*/}}
{{- define "oneuptime.env.smsAndCallProviders" }}
{{- $sms := .Values.smsProvider | default dict }}
{{- $smsProvider := trim (toString (default "" $sms.provider)) }}
{{- if $smsProvider }}
{{- $smsExisting := $sms.existingSecret | default dict }}
{{- $smsSecretName := trim (toString (default "" $smsExisting.name)) }}
{{- $smsSecretKey := trim (toString (default "" $smsExisting.secretsKey)) | default "secretsJson" }}

- name: GLOBAL_SMS_PROVIDER
  value: {{ include "oneuptime.envValue" $sms.provider }}
{{- if trim (toString (default "" $sms.configJson)) }}

- name: GLOBAL_SMS_PROVIDER_CONFIG_JSON
  value: {{ include "oneuptime.envValue" $sms.configJson }}
{{- end }}
{{- if or $smsSecretName (trim (toString (default "" $sms.secretsJson))) }}

- name: GLOBAL_SMS_PROVIDER_SECRETS_JSON
  {{- if $smsSecretName }}
  valueFrom:
    secretKeyRef:
      name: {{ $smsSecretName | quote }}
      key: {{ $smsSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Values" .Values "Release" .Release "Name" "GLOBAL_SMS_PROVIDER_SECRETS_JSON" "Optional" .IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $sms.secretsJson }}
  {{- end }}
  {{- end }}
{{- end }}
{{- end }}
{{- $call := .Values.callProvider | default dict }}
{{- $callProvider := trim (toString (default "" $call.provider)) }}
{{- if $callProvider }}
{{- $callExisting := $call.existingSecret | default dict }}
{{- $callSecretName := trim (toString (default "" $callExisting.name)) }}
{{- $callSecretKey := trim (toString (default "" $callExisting.secretsKey)) | default "secretsJson" }}

- name: GLOBAL_CALL_PROVIDER
  value: {{ include "oneuptime.envValue" $call.provider }}
{{- if trim (toString (default "" $call.configJson)) }}

- name: GLOBAL_CALL_PROVIDER_CONFIG_JSON
  value: {{ include "oneuptime.envValue" $call.configJson }}
{{- end }}
{{- if or $callSecretName (trim (toString (default "" $call.secretsJson))) }}

- name: GLOBAL_CALL_PROVIDER_SECRETS_JSON
  {{- if $callSecretName }}
  valueFrom:
    secretKeyRef:
      name: {{ $callSecretName | quote }}
      key: {{ $callSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Values" .Values "Release" .Release "Name" "GLOBAL_CALL_PROVIDER_SECRETS_JSON" "Optional" .IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $call.secretsJson }}
  {{- end }}
  {{- end }}
{{- end }}
{{- end }}
{{- end }}

{{/*
The server's own email settings, set by email in the values (#7738): handed
to every workload that runs the server's env helper as the GLOBAL_EMAIL_
variables, which packages/Common/Types/Email/ServerEmailEnvironment.ts reads.
Once GLOBAL_EMAIL_SERVER_TYPE is set, the settings are the ones they
describe, and the ones saved in the Admin Dashboard are not used.

They are rendered only when email.serverType is set: an install that leaves
the block empty renders exactly as before, and hides no GLOBAL_EMAIL_
variable an operator sets with extraEnv. The settings read at most one
password or key: the SMTP password (with a username), the OAuth client
secret (oauth, or microsoft-graph), or the provider's API key, server token
or secret access key (not with the server's IAM role). It comes from its
value, or from the Secret email.existingSecret names, under
email.existingSecret.key, or else under the name of its value
(oneuptime.env.emailSecretRead).

Refused rather than rendered, each saying what to change:
  - another email value without serverType, which nothing would read;
  - settings without the password or key they read, in neither its value
    nor existingSecret.name;
  - a password or key and existingSecret.name together, as twilio.authToken
    and twilio.existingSecret are: the Secret is there to keep it out of the
    values Helm stores with every revision;
  - existingSecret.name with settings that read no password or key.
Whether the rest is right - an address, a port, a Region - the app says, in
its log, in Admin Dashboard > Settings > Emails and in the server's sending
status, and sends no email until it is. Values are read through parentheses
and defaults, so values from before email existed (helm upgrade
--reuse-values) still render.
*/}}
{{- define "oneuptime.env.email" }}
{{- $email := .Values.email | default dict }}
{{- $smtp := $email.smtp | default dict }}
{{- $oauth := $smtp.oauth | default dict }}
{{- $sendgrid := $email.sendgrid | default dict }}
{{- $ses := $email.amazonSes | default dict }}
{{- $mailgun := $email.mailgun | default dict }}
{{- $postmark := $email.postmark | default dict }}
{{- $resend := $email.resend | default dict }}
{{- $existing := $email.existingSecret | default dict }}
{{- $serverType := trim (toString (default "" $email.serverType)) }}
{{- $secretName := trim (toString (default "" $existing.name)) }}
{{- /* Each value, by the path an operator sets it at. */}}
{{- $settings := list }}
{{- $settings = append $settings (list "email.fromEmail" $email.fromEmail) }}
{{- $settings = append $settings (list "email.fromName" $email.fromName) }}
{{- $settings = append $settings (list "email.smtp.transport" $smtp.transport) }}
{{- $settings = append $settings (list "email.smtp.host" $smtp.host) }}
{{- $settings = append $settings (list "email.smtp.port" $smtp.port) }}
{{- $settings = append $settings (list "email.smtp.requireTls" $smtp.requireTls) }}
{{- $settings = append $settings (list "email.smtp.authType" $smtp.authType) }}
{{- $settings = append $settings (list "email.smtp.username" $smtp.username) }}
{{- $settings = append $settings (list "email.smtp.password" $smtp.password) }}
{{- $settings = append $settings (list "email.smtp.oauth.providerType" $oauth.providerType) }}
{{- $settings = append $settings (list "email.smtp.oauth.clientId" $oauth.clientId) }}
{{- $settings = append $settings (list "email.smtp.oauth.clientSecret" $oauth.clientSecret) }}
{{- $settings = append $settings (list "email.smtp.oauth.tokenUrl" $oauth.tokenUrl) }}
{{- $settings = append $settings (list "email.smtp.oauth.scope" $oauth.scope) }}
{{- $settings = append $settings (list "email.sendgrid.apiKey" $sendgrid.apiKey) }}
{{- $settings = append $settings (list "email.amazonSes.authenticationType" $ses.authenticationType) }}
{{- $settings = append $settings (list "email.amazonSes.accessKeyId" $ses.accessKeyId) }}
{{- $settings = append $settings (list "email.amazonSes.secretAccessKey" $ses.secretAccessKey) }}
{{- $settings = append $settings (list "email.amazonSes.region" $ses.region) }}
{{- $settings = append $settings (list "email.mailgun.apiKey" $mailgun.apiKey) }}
{{- $settings = append $settings (list "email.mailgun.domain" $mailgun.domain) }}
{{- $settings = append $settings (list "email.mailgun.region" $mailgun.region) }}
{{- $settings = append $settings (list "email.postmark.serverToken" $postmark.serverToken) }}
{{- $settings = append $settings (list "email.resend.apiKey" $resend.apiKey) }}
{{- if not $serverType }}
{{- $unread := list }}
{{- range $setting := $settings }}
{{- if trim (toString (default "" (index $setting 1))) }}
{{- $unread = append $unread (index $setting 0) }}
{{- end }}
{{- end }}
{{- if $secretName }}
{{- $unread = append $unread "email.existingSecret.name" }}
{{- end }}
{{- if $unread }}
{{- fail (printf "email.serverType is empty, so OneUptime reads none of the other email values, and these are set: %s. Set email.serverType to send the server's email with them, or clear them to set email up in the Admin Dashboard." (join ", " $unread)) }}
{{- end }}
{{- else }}
{{- $read := include "oneuptime.env.emailSecretRead" . | fromYaml }}
{{- $readPath := toString (default "" $read.path) }}
{{- /* The passwords and keys, by path, each with its variable. */}}
{{- $secrets := list }}
{{- $secrets = append $secrets (list "email.smtp.password" "GLOBAL_EMAIL_SMTP_PASSWORD" $smtp.password) }}
{{- $secrets = append $secrets (list "email.smtp.oauth.clientSecret" "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET" $oauth.clientSecret) }}
{{- $secrets = append $secrets (list "email.sendgrid.apiKey" "GLOBAL_EMAIL_SENDGRID_API_KEY" $sendgrid.apiKey) }}
{{- $secrets = append $secrets (list "email.amazonSes.secretAccessKey" "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY" $ses.secretAccessKey) }}
{{- $secrets = append $secrets (list "email.mailgun.apiKey" "GLOBAL_EMAIL_MAILGUN_API_KEY" $mailgun.apiKey) }}
{{- $secrets = append $secrets (list "email.postmark.serverToken" "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN" $postmark.serverToken) }}
{{- $secrets = append $secrets (list "email.resend.apiKey" "GLOBAL_EMAIL_RESEND_API_KEY" $resend.apiKey) }}
{{- if $secretName }}
{{- range $secret := $secrets }}
{{- if trim (toString (default "" (index $secret 2))) }}
{{- fail (printf "%s and email.existingSecret.name are both set. Set one of them: to read the password or key from the Secret %s, clear %s (--set %s=\"\")." (index $secret 0) $secretName (index $secret 0) (index $secret 0)) }}
{{- end }}
{{- end }}
{{- if not $readPath }}
{{- fail (printf "email.existingSecret.name is set, but the email settings these values describe read no password or key, so nothing would read the Secret %s. Clear email.existingSecret.name.%s" $secretName (toString (default "" $read.unread))) }}
{{- end }}
{{- else if $readPath }}
{{- range $secret := $secrets }}
{{- if and (eq (index $secret 0) $readPath) (not (trim (toString (default "" (index $secret 2))))) }}
{{- fail (printf "%s is empty, and so is email.existingSecret.name: %s Set %s, or name the Secret that holds it in email.existingSecret.name." $readPath $read.why $readPath) }}
{{- end }}
{{- end }}
{{- end }}
{{- $secretKey := trim (toString (default "" $existing.key)) | default (toString (default "" $read.key)) }}

- name: GLOBAL_EMAIL_SERVER_TYPE
  value: {{ include "oneuptime.envValue" $email.serverType }}

- name: GLOBAL_EMAIL_FROM_EMAIL
  value: {{ include "oneuptime.envValue" $email.fromEmail }}

- name: GLOBAL_EMAIL_FROM_NAME
  value: {{ include "oneuptime.envValue" $email.fromName }}

- name: GLOBAL_EMAIL_SMTP_TRANSPORT
  value: {{ include "oneuptime.envValue" $smtp.transport }}

- name: GLOBAL_EMAIL_SMTP_HOST
  value: {{ include "oneuptime.envValue" $smtp.host }}

- name: GLOBAL_EMAIL_SMTP_PORT
  value: {{ include "oneuptime.envValue" $smtp.port }}

- name: GLOBAL_EMAIL_SMTP_REQUIRE_TLS
  value: {{ include "oneuptime.envValue" $smtp.requireTls }}

- name: GLOBAL_EMAIL_SMTP_AUTH_TYPE
  value: {{ include "oneuptime.envValue" $smtp.authType }}

- name: GLOBAL_EMAIL_SMTP_USERNAME
  value: {{ include "oneuptime.envValue" $smtp.username }}

- name: GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE
  value: {{ include "oneuptime.envValue" $oauth.providerType }}

- name: GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID
  value: {{ include "oneuptime.envValue" $oauth.clientId }}

- name: GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL
  value: {{ include "oneuptime.envValue" $oauth.tokenUrl }}

- name: GLOBAL_EMAIL_SMTP_OAUTH_SCOPE
  value: {{ include "oneuptime.envValue" $oauth.scope }}

- name: GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE
  value: {{ include "oneuptime.envValue" $ses.authenticationType }}

- name: GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID
  value: {{ include "oneuptime.envValue" $ses.accessKeyId }}

- name: GLOBAL_EMAIL_AMAZON_SES_REGION
  value: {{ include "oneuptime.envValue" $ses.region }}

- name: GLOBAL_EMAIL_MAILGUN_DOMAIN
  value: {{ include "oneuptime.envValue" $mailgun.domain }}

- name: GLOBAL_EMAIL_MAILGUN_REGION
  value: {{ include "oneuptime.envValue" $mailgun.region }}
{{- /* A password or key set in the values is read from <release>-integrations (#12865). */}}
{{- $integrations := include "oneuptime.integrations.inline" . | fromJson }}
{{- range $secret := $secrets }}

- name: {{ index $secret 1 }}
  {{- if and $secretName (eq (index $secret 0) $readPath) }}
  valueFrom:
    secretKeyRef:
      name: {{ $secretName | quote }}
      key: {{ $secretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" (index $secret 1) "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" (index $secret 2) }}
  {{- end }}
  {{- end }}
{{- end }}
{{- end }}
{{- end }}

{{/*
The password or key the email settings in the values read, as YAML: its
path, the key it is read under from email.existingSecret by default, and why
the settings need it. All empty when they read none: an SMTP server signed
in to with no username, or without signing in; Amazon SES signed in as the
server's IAM role. As the app reads them (ServerEmailEnvironment.read). For
an SMTP server with no username, unread says how to sign in with the
password a Secret holds: the username left out is the likelier mistake.
*/}}
{{- define "oneuptime.env.emailSecretRead" -}}
{{- $email := .Values.email | default dict }}
{{- $smtp := $email.smtp | default dict }}
{{- $ses := $email.amazonSes | default dict }}
{{- $serverType := trim (toString (default "" $email.serverType)) }}
{{- $transport := trim (toString (default "" $smtp.transport)) }}
{{- $authType := trim (toString (default "" $smtp.authType)) }}
{{- $username := trim (toString (default "" $smtp.username)) }}
{{- $sesAuthentication := trim (toString (default "" $ses.authenticationType)) }}
{{- if and (eq $serverType "custom-smtp") (or (eq $transport "microsoft-graph") (eq $authType "oauth")) }}
path: email.smtp.oauth.clientSecret
key: smtpOAuthClientSecret
why: "the OAuth app signs in with its client secret (for jwt-bearer, its private key)."
{{- else if and (eq $serverType "custom-smtp") (ne $authType "none") $username }}
path: email.smtp.password
key: smtpPassword
why: "the mail server is signed in to with email.smtp.username and a password. To send without signing in, set email.smtp.authType to none."
{{- else if eq $serverType "sendgrid" }}
path: email.sendgrid.apiKey
key: sendgridApiKey
why: "SendGrid sends nothing without it."
{{- else if and (eq $serverType "amazon-ses") (ne $sesAuthentication "server-iam-role") }}
path: email.amazonSes.secretAccessKey
key: amazonSesSecretAccessKey
why: "Amazon SES is signed in to with an access key, unless email.amazonSes.authenticationType is server-iam-role."
{{- else if eq $serverType "mailgun" }}
path: email.mailgun.apiKey
key: mailgunApiKey
why: "Mailgun sends nothing without it."
{{- else if eq $serverType "postmark" }}
path: email.postmark.serverToken
key: postmarkServerToken
why: "Postmark sends nothing without it."
{{- else if eq $serverType "resend" }}
path: email.resend.apiKey
key: resendApiKey
why: "Resend sends nothing without it."
{{- else if and (eq $serverType "custom-smtp") (ne $authType "none") }}
path: ""
key: ""
why: ""
unread: " To sign in to the mail server with the password the Secret holds, set email.smtp.username too."
{{- else }}
path: ""
key: ""
why: ""
{{- end }}
{{- end }}

{{/*
One credential of ssl.acme (#12984), as its env entry, for
oneuptime.env.runtime: from the Secret ssl.acme.existingSecret names - left
unset when that Secret does not hold it, as one with the Cloudflare token
alone holds no Route 53 key - else from <release>-integrations when the
values set it (Inline), else empty.
  {{- include "oneuptime.env.acmeCredential" (dict "Root" $ "Inline" $integrations "Name" "ACME_EAB_HMAC_KEY" "KeyOf" "hmacKeyKey" "Key" "hmacKey") }}
*/}}
{{- define "oneuptime.env.acmeCredential" }}
{{- $secret := ((.Root.Values.ssl | default dict).acme | default dict).existingSecret | default dict }}
{{- $secretName := trim (toString (default "" $secret.name)) }}

- name: {{ .Name }}
  {{- if $secretName }}
  valueFrom:
    secretKeyRef:
      name: {{ $secretName | quote }}
      key: {{ trim (toString (default "" (index $secret .KeyOf))) | default .Key | quote }}
      optional: true
  {{- else if .Inline }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" .Inline "Release" .Root.Release "Name" .Name "Optional" .Root.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: ""
  {{- end }}
  {{- else }}
  value: ""
  {{- end }}
{{- end }}

{{/*
The backup an upgrade takes before its schema migrations, with the Enterprise
Edition's backups set up (#12908,
Common/Server/Infrastructure/Postgres/PreUpgradeBackup.ts): how long the
migrations wait for it, and whether this upgrade migrates without it. For what
applies the migrations: the migrate Job, or every pod with migrate.enabled:
false.
*/}}
{{- define "oneuptime.env.preUpgradeBackup" -}}
{{- $backup := .Values.migrate.preUpgradeBackup | default dict -}}
{{- if not (kindIs "invalid" $backup.timeoutMinutes) }}
- name: DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES
  value: {{ $backup.timeoutMinutes | quote }}
{{- end }}
{{- if $backup.skip }}
- name: SKIP_PRE_UPGRADE_BACKUP
  value: "true"
{{- end }}
{{- end }}

{{/*
The migrate Job's activeDeadlineSeconds, when set: the backup an upgrade takes
before its migrations is not counted against them, so its whole wait
(preUpgradeBackup.timeoutMinutes) is added, unless the backup is skipped.
*/}}
{{- define "oneuptime.migrate.activeDeadlineSeconds" -}}
{{- $backup := .Values.migrate.preUpgradeBackup | default dict -}}
{{- $backupSeconds := 0 -}}
{{- if not $backup.skip -}}
{{- $backupSeconds = mul (int ($backup.timeoutMinutes | default 60)) 60 -}}
{{- end -}}
{{- add (int .Values.migrate.activeDeadlineSeconds) $backupSeconds -}}
{{- end }}

{{/*
The Helm hook the migrate Job runs as with migrate.hook (#13023), or nothing
without it:

  post-install   on an install, once the release's objects are applied;
  pre-upgrade    on an upgrade, so the migrations are in before a pod rolls;
  post-upgrade   on an upgrade that brings the database the Job connects to
                 (oneuptime.migrate.databaseComesLater). Helm runs every
                 pre-upgrade hook before it applies the release, so a
                 pre-upgrade Job would wait for that database until Helm's
                 timeout: the second run of a one-pass CloudNativePG install
                 that timed out, or a switch to the Altinity operator.

The pods do not wait for a Job that runs after them (oneuptime.env.runtime),
as on an install. The context may lack Capabilities (oneuptime.env.runtime has
none), so only values and core objects are read.
*/}}
{{- define "oneuptime.migrate.hook" -}}
{{- if .Values.migrate.hook -}}
{{- if .Release.IsInstall -}}
post-install
{{- else if include "oneuptime.migrate.databaseComesLater" . -}}
post-upgrade
{{- else -}}
pre-upgrade
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
"true" when the migrate Job runs after the release's objects are applied
(post-install or post-upgrade), so the pods must not wait for it.
*/}}
{{- define "oneuptime.migrate.runsAfterRelease" -}}
{{- if hasPrefix "post-" (include "oneuptime.migrate.hook" .) -}}true{{- end -}}
{{- end -}}

{{/*
"true" on an upgrade, against a real cluster, whose database the migrate Job
waits for comes with this upgrade: OneUptime runs on CloudNativePG (or the
Altinity operator's ClickHouse), not in the middle of a move onto it (whose
cutover hook creates the cluster before the Job runs), and the Service the
Job's init container waits for (<release>-postgresql-cnpg-rw, or
<release>-clickhouse-altinity) is not there yet: the operator makes it once
the Cluster or ClickHouseInstallation exists, and this upgrade applies that
in the release, or in the hook that applies it once its API is served.
Under `helm template` nothing is looked at, and every render is an install.
*/}}
{{- define "oneuptime.migrate.databaseComesLater" -}}
{{- if and (not .Release.IsInstall) (include "oneuptime.databaseMove.liveCluster" .) -}}
{{- if and (include "oneuptime.postgres.onCnpg" .) (not (include "oneuptime.cnpg.moving" .)) (not (lookup "v1" "Service" .Release.Namespace (printf "%s-postgresql-cnpg-rw" .Release.Name))) -}}
true
{{- else if and (include "oneuptime.clickhouse.onAltinity" .) (not (include "oneuptime.altinity.moving" .)) (not (lookup "v1" "Service" .Release.Namespace (printf "%s-clickhouse-altinity" .Release.Name))) -}}
true
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The migrate Job's helm.sh/hook-weight, as a number: migrate.annotations'
when it sets one, else -5. The hooks that apply a database's custom resource
once its API is served (oneuptime.applyWhenServedJob) run just before it.
*/}}
{{- define "oneuptime.migrate.hookWeight" -}}
{{- atoi (toString (index (.Values.migrate.annotations | default dict) "helm.sh/hook-weight" | default "-5")) -}}
{{- end -}}

{{- define "oneuptime.env.runtime" }}
{{- $vapidPrivateKeySecret := include "oneuptime.vapid.existingSecretName" $ }}
{{- /* The credentials set in the values, which the pods read from <release>-integrations (templates/_integrations.tpl, #12865). */}}
{{- $integrations := include "oneuptime.integrations.inline" $ | fromJson }}
{{- /* Signs web push, which the nginx gateway (WithoutIntegrations) never sends. */}}
{{- if not $.WithoutIntegrations }}

- name: VAPID_PRIVATE_KEY
  {{- if $vapidPrivateKeySecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $vapidPrivateKeySecret | quote }}
      key: {{ include "oneuptime.vapid.privateKeyKey" $ | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "VAPID_PRIVATE_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.vapid.privateKey }}
  {{- end }}
  {{- end }}
{{- end }}

{{- /*
Malware scanning (clamav): the in-cluster ClamAV when clamav.enabled, else a
clamd of your own at clamav.host, else none - and then nothing is scanned.
*/}}
- name: CLAMAV_HOST
  value: {{ ternary (printf "%s-clamav" $.Release.Name) (default "" ($.Values.clamav).host) (($.Values.clamav).enabled | default false) | quote }}

- name: CLAMAV_PORT
  value: {{ ternary 3310 (($.Values.clamav).port | default 3310) (($.Values.clamav).enabled | default false) | toString | quote }}

{{- /* Sends push notifications to the mobile app, which the nginx gateway never sends (#12865). */}}
{{- if not $.WithoutIntegrations }}

- name: EXPO_ACCESS_TOKEN
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" $.Values.expo.existingSecret "KeyOf" "accessTokenKey" "Key" "accessToken") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "EXPO_ACCESS_TOKEN" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.expo.accessToken | quote }}
  {{- end }}
  {{- end }}
{{- end }}

- name: PUSH_NOTIFICATION_RELAY_URL
  value: {{ default "https://oneuptime.com/api/notification/push-relay/send" $.Values.pushNotification.relayUrl | quote }}

{{- /*
Unset renders empty, which the app reads as "only where billing is on". An
explicit false must stay false, so this cannot be `default`: false is empty
to `default`, and would render as unset - a relay again where billing is on.
*/}}
- name: PUSH_NOTIFICATION_RELAY_SERVER_ENABLED
  value: {{ if kindIs "bool" ($.Values.pushNotification).relayServerEnabled }}{{ ternary "true" "false" ($.Values.pushNotification).relayServerEnabled | quote }}{{ else }}""{{ end }}
{{- /*
  The integrations' settings and credentials, from here to CAPTCHA's secret,
  and billing's further down: WithoutIntegrations leaves them out of the
  nginx gateway, which reads none of them (#12865).
*/}}
{{- if not $.WithoutIntegrations }}
{{- include "oneuptime.env.twilio" $ }}
{{- include "oneuptime.env.smsAndCallProviders" $ }}
{{- include "oneuptime.env.email" $ }}

{{- /*
  Each credential below comes from the integration's existingSecret, else from
  <release>-integrations when the values set it (#12865), else is the empty
  value it always was.
*/}}
- name: SLACK_APP_CLIENT_SECRET
  {{- if $.Values.slackApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.slackApp.existingSecret.name }}
      key: {{ $.Values.slackApp.existingSecret.clientSecretKey }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "SLACK_APP_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.slackApp.clientSecret }}
  {{- end }}
  {{- end }}

- name: SLACK_APP_SIGNING_SECRET
  {{- if $.Values.slackApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.slackApp.existingSecret.name }}
      key: {{ $.Values.slackApp.existingSecret.signingSecretKey }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "SLACK_APP_SIGNING_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ $.Values.slackApp.signingSecret | quote }}
  {{- end }}
  {{- end }}

- name: MICROSOFT_TEAMS_APP_CLIENT_SECRET
  {{- if $.Values.microsoftTeamsApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.microsoftTeamsApp.existingSecret.name | quote }}
      key: {{ $.Values.microsoftTeamsApp.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "MICROSOFT_TEAMS_APP_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.microsoftTeamsApp.clientSecret }}
  {{- end }}
  {{- end }}

- name: ZOOM_APP_CLIENT_SECRET
  {{- if $.Values.zoomApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.zoomApp.existingSecret.name | quote }}
      key: {{ $.Values.zoomApp.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "ZOOM_APP_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.zoomApp.clientSecret | quote }}
  {{- end }}
  {{- end }}

- name: ZOOM_APP_WEBHOOK_SECRET_TOKEN
  {{- if $.Values.zoomApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.zoomApp.existingSecret.name | quote }}
      key: {{ $.Values.zoomApp.existingSecret.webhookSecretTokenKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "ZOOM_APP_WEBHOOK_SECRET_TOKEN" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.zoomApp.webhookSecretToken | quote }}
  {{- end }}
  {{- end }}

- name: GOOGLE_MEET_APP_CLIENT_SECRET
  {{- if $.Values.googleMeetApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.googleMeetApp.existingSecret.name | quote }}
      key: {{ $.Values.googleMeetApp.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "GOOGLE_MEET_APP_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.googleMeetApp.clientSecret | quote }}
  {{- end }}
  {{- end }}

- name: MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET
  {{- if $.Values.microsoftTeamsMeetingsApp.existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.microsoftTeamsMeetingsApp.existingSecret.name | quote }}
      key: {{ $.Values.microsoftTeamsMeetingsApp.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.microsoftTeamsMeetingsApp.clientSecret | quote }}
  {{- end }}
  {{- end }}

{{- /*
The tenant a single-tenant Teams meetings app is registered in, where its
sign-in goes; empty for a multi-tenant app. From the existing secret only when
it names a tenantIdKey: a secret made for the id and the secret alone keeps
working.
*/}}
{{- $teamsMeetingsSecret := $.Values.microsoftTeamsMeetingsApp.existingSecret | default dict }}
- name: MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID
  {{- if $teamsMeetingsSecret.tenantIdKey }}
  valueFrom:
    secretKeyRef:
      name: {{ $teamsMeetingsSecret.name | quote }}
      key: {{ $teamsMeetingsSecret.tenantIdKey | quote }}
  {{- else }}
  value: {{ default "" $.Values.microsoftTeamsMeetingsApp.tenantId | quote }}
  {{- end }}

{{- /*
Cloud > Connect: the AWS identity that signs in to customers' read-only IAM
roles. The app reads it for a test and for the role setup the form shows, and
the worker for every read, so it is part of the runtime env. Unset, both are
empty, and OneUptime signs in as the pods' own IAM role (serviceAccount) when
they have one; without one either, AWS accounts connect with an access key.
*/}}
- name: CLOUD_CONNECT_AWS_ACCESS_KEY_ID
  {{- if (($.Values.cloudConnect).aws).existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.cloudConnect.aws.existingSecret.name | quote }}
      key: {{ $.Values.cloudConnect.aws.existingSecret.accessKeyIdKey | quote }}
  {{- else }}
  value: {{ default "" (($.Values.cloudConnect).aws).accessKeyId | quote }}
  {{- end }}

- name: CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY
  {{- if (($.Values.cloudConnect).aws).existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.cloudConnect.aws.existingSecret.name | quote }}
      key: {{ $.Values.cloudConnect.aws.existingSecret.secretAccessKeyKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" (($.Values.cloudConnect).aws).secretAccessKey | quote }}
  {{- end }}
  {{- end }}

{{- /* From gitHubApp.existingSecret, else from <release>-integrations when set (#12865). */}}
- name: GITHUB_APP_CLIENT_SECRET
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" ($.Values.gitHubApp).existingSecret "KeyOf" "clientSecretKey" "Key" "clientSecret") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "GITHUB_APP_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.gitHubApp.clientSecret }}
  {{- end }}
  {{- end }}

- name: GITHUB_APP_PRIVATE_KEY
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" ($.Values.gitHubApp).existingSecret "KeyOf" "privateKeyKey" "Key" "privateKey") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "GITHUB_APP_PRIVATE_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ $.Values.gitHubApp.privateKey | quote }}
  {{- end }}
  {{- end }}

- name: GITHUB_APP_WEBHOOK_SECRET
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" ($.Values.gitHubApp).existingSecret "KeyOf" "webhookSecretKey" "Key" "webhookSecret") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "GITHUB_APP_WEBHOOK_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.gitHubApp.webhookSecret }}
  {{- end }}
  {{- end }}

- name: MICROSOFT_SIGN_IN_CLIENT_SECRET
  {{- if ($.Values.microsoftSignInApp).existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.microsoftSignInApp.existingSecret.name | quote }}
      key: {{ $.Values.microsoftSignInApp.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "MICROSOFT_SIGN_IN_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ($.Values.microsoftSignInApp).clientSecret | quote }}
  {{- end }}
  {{- end }}

- name: GOOGLE_SIGN_IN_CLIENT_SECRET
  {{- if ($.Values.googleSignInApp).existingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.googleSignInApp.existingSecret.name | quote }}
      key: {{ $.Values.googleSignInApp.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "GOOGLE_SIGN_IN_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ($.Values.googleSignInApp).clientSecret | quote }}
  {{- end }}
  {{- end }}

{{- /*
Cloud marketplaces (AWS, Microsoft, Google Cloud and Vercel Marketplace). Read
only where billing is enabled; each marketplace is offered only when all of its
values are set. Secrets can come from an existing Kubernetes secret.
*/}}
- name: AWS_MARKETPLACE_ACCESS_KEY_ID
  value: {{ default "" ((($.Values.cloudMarketplace).aws).accessKeyId) | quote }}
- name: AWS_MARKETPLACE_SECRET_ACCESS_KEY
  {{- if ((($.Values.cloudMarketplace).aws).existingSecret) }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.cloudMarketplace.aws.existingSecret.name | quote }}
      key: {{ $.Values.cloudMarketplace.aws.existingSecret.secretAccessKeyKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "AWS_MARKETPLACE_SECRET_ACCESS_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ((($.Values.cloudMarketplace).aws).secretAccessKey) | quote }}
  {{- end }}
  {{- end }}
- name: AWS_MARKETPLACE_PRODUCT_CODE
  value: {{ default "" ((($.Values.cloudMarketplace).aws).productCode) | quote }}
- name: AWS_MARKETPLACE_EVENTS_SECRET
  {{- if ((($.Values.cloudMarketplace).aws).existingSecret) }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.cloudMarketplace.aws.existingSecret.name | quote }}
      key: {{ $.Values.cloudMarketplace.aws.existingSecret.eventsSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "AWS_MARKETPLACE_EVENTS_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ((($.Values.cloudMarketplace).aws).eventsSecret) | quote }}
  {{- end }}
  {{- end }}
- name: AZURE_MARKETPLACE_TENANT_ID
  value: {{ default "" ((($.Values.cloudMarketplace).azure).tenantId) | quote }}
- name: AZURE_MARKETPLACE_CLIENT_ID
  value: {{ default "" ((($.Values.cloudMarketplace).azure).clientId) | quote }}
- name: AZURE_MARKETPLACE_CLIENT_SECRET
  {{- if ((($.Values.cloudMarketplace).azure).existingSecret) }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.cloudMarketplace.azure.existingSecret.name | quote }}
      key: {{ $.Values.cloudMarketplace.azure.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "AZURE_MARKETPLACE_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ((($.Values.cloudMarketplace).azure).clientSecret) | quote }}
  {{- end }}
  {{- end }}
- name: GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID
  value: {{ default "" ((($.Values.cloudMarketplace).googleCloud).providerId) | quote }}
- name: GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY
  {{- if ((($.Values.cloudMarketplace).googleCloud).existingSecret) }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.cloudMarketplace.googleCloud.existingSecret.name | quote }}
      key: {{ $.Values.cloudMarketplace.googleCloud.existingSecret.serviceAccountKeyKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ((($.Values.cloudMarketplace).googleCloud).serviceAccountKey) | quote }}
  {{- end }}
  {{- end }}
- name: GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME
  value: {{ default "" ((($.Values.cloudMarketplace).googleCloud).serviceName) | quote }}
- name: GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC
  value: {{ default "" ((($.Values.cloudMarketplace).googleCloud).usageMetric) | quote }}
- name: GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL
  value: {{ default "" ((($.Values.cloudMarketplace).googleCloud).pubSubServiceAccountEmail) | quote }}
- name: GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE
  value: {{ default "" ((($.Values.cloudMarketplace).googleCloud).signupAudience) | quote }}
- name: GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE
  value: {{ default "" ((($.Values.cloudMarketplace).googleCloud).pubSubAudience) | quote }}
- name: VERCEL_MARKETPLACE_CLIENT_ID
  value: {{ default "" ((($.Values.cloudMarketplace).vercel).clientId) | quote }}
- name: VERCEL_MARKETPLACE_CLIENT_SECRET
  {{- if ((($.Values.cloudMarketplace).vercel).existingSecret) }}
  valueFrom:
    secretKeyRef:
      name: {{ $.Values.cloudMarketplace.vercel.existingSecret.name | quote }}
      key: {{ $.Values.cloudMarketplace.vercel.existingSecret.clientSecretKey | quote }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "VERCEL_MARKETPLACE_CLIENT_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" ((($.Values.cloudMarketplace).vercel).clientSecret) | quote }}
  {{- end }}
  {{- end }}

{{- /*
  Checks a sign-up's CAPTCHA, which the nginx gateway never does; the site key
  is public, and stays in oneuptime.env.common (#12865).
*/}}
- name: CAPTCHA_SECRET_KEY
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" $.Values.captcha.existingSecret "KeyOf" "secretKeyKey" "Key" "secretKey") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "CAPTCHA_SECRET_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.captcha.secretKey | quote }}
  {{- end }}
  {{- end }}
{{- end }}

- name: OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL
  value: {{ default "" $.Values.openSourceDeployment.webhookUrl | quote }}

- name: NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER
  value: {{ include "oneuptime.envValue" $.Values.notifications.webhooks.slack.onCreateUser }}

- name: NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT
  value: {{ include "oneuptime.envValue" $.Values.notifications.webhooks.slack.onCreateProject }}

- name: NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT
  value: {{ include "oneuptime.envValue" $.Values.notifications.webhooks.slack.onDeleteProject }}

- name: NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE
  value: {{ include "oneuptime.envValue" $.Values.notifications.webhooks.slack.onSubscriptionUpdate }}

- name: NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK
  value: {{ include "oneuptime.envValue" $.Values.notifications.webhooks.slack.onAiFeedback }}

- name: LETS_ENCRYPT_NOTIFICATION_EMAIL
  value: {{ include "oneuptime.envValue" $.Values.letsEncrypt.email }}

{{- /*
letsEncrypt.enabled: free certificates for custom domains where OneUptime does
not end TLS for its own address (ssl.provision off). The server makes and keeps
the account key, as it does with ssl.provision.
*/}}
- name: CUSTOM_DOMAIN_CERTIFICATES
  value: {{ ternary "letsencrypt" "" (eq (toString (($.Values.letsEncrypt).enabled)) "true") | quote }}

{{- /*
letsEncrypt.customDomainCertificateEmails: false stops the emails to a
project's owners about its custom domains' certificates (#12983).
*/}}
- name: CUSTOM_DOMAIN_CERTIFICATE_EMAILS
  value: {{ ternary "false" "true" (eq (toString (($.Values.letsEncrypt).customDomainCertificateEmails)) "false") | quote }}

- name: LETS_ENCRYPT_ACCOUNT_KEY
  {{- $leExistingSecret := include "oneuptime.letsEncrypt.existingSecretName" $ }}
  {{- if $leExistingSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ $leExistingSecret }}
      key: {{ include "oneuptime.letsEncrypt.accountKeyKey" $ }}
  {{- else }}
  {{- /* From <release>-integrations when set (#12865). The nginx gateway keeps it: its certificate jobs share the code that reads it. */}}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "LETS_ENCRYPT_ACCOUNT_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.letsEncrypt.accountKey }}
  {{- end }}
  {{- end }}

{{- /*
  ssl.acme (#12984): the ACME server certificates are ordered from, and host's
  name proved over DNS. The app and the workers order certificates; the nginx
  gateway (WithoutIntegrations) orders none.
*/}}
{{- if not $.WithoutIntegrations }}
{{- $acme := ($.Values.ssl | default dict).acme | default dict }}
{{- $acmeDns := $acme.dns01 | default dict }}
{{- $acmeRoute53 := $acmeDns.route53 | default dict }}

- name: ACME_DIRECTORY_URL
  value: {{ include "oneuptime.envValue" (default "" $acme.directoryUrl) }}

- name: ACME_EAB_KID
  value: {{ include "oneuptime.envValue" (default "" ($acme.externalAccountBinding | default dict).keyId) }}
{{- include "oneuptime.env.acmeCredential" (dict "Root" $ "Inline" $integrations "Name" "ACME_EAB_HMAC_KEY" "KeyOf" "hmacKeyKey" "Key" "hmacKey") }}

- name: ACME_DNS_PROVIDER
  value: {{ include "oneuptime.envValue" (default "" $acmeDns.provider) }}
{{- include "oneuptime.env.acmeCredential" (dict "Root" $ "Inline" $integrations "Name" "ACME_DNS_CLOUDFLARE_API_TOKEN" "KeyOf" "apiTokenKey" "Key" "apiToken") }}
{{- /* An access key ID is no secret: set in the values, it is a value. */}}
{{- if trim (toString (default "" $acmeRoute53.accessKeyId)) }}

- name: ACME_DNS_ROUTE53_ACCESS_KEY_ID
  value: {{ include "oneuptime.envValue" $acmeRoute53.accessKeyId }}
{{- else }}
{{- include "oneuptime.env.acmeCredential" (dict "Root" $ "Name" "ACME_DNS_ROUTE53_ACCESS_KEY_ID" "KeyOf" "accessKeyIdKey" "Key" "accessKeyId") }}
{{- end }}
{{- include "oneuptime.env.acmeCredential" (dict "Root" $ "Inline" $integrations "Name" "ACME_DNS_ROUTE53_SECRET_ACCESS_KEY" "KeyOf" "secretAccessKeyKey" "Key" "secretAccessKey") }}

- name: ACME_DNS_ROUTE53_HOSTED_ZONE_ID
  value: {{ include "oneuptime.envValue" (default "" $acmeRoute53.hostedZoneId) }}
{{- end }}

- name: ENCRYPTION_SECRET
  {{- /* From the release Secret when set in the values, as ONEUPTIME_SECRET is (oneuptime.env.oneuptimeSecret). */}}
  {{- if $.Values.encryptionSecret }}
  valueFrom:
    secretKeyRef:
      name: {{ include "oneuptime.releaseKeys.secretName" $ }}
      key: encryption-secret
  {{- else }}
  {{- if ((($.Values.externalSecrets).encryptionSecret).existingSecret).name }}
  valueFrom:
    secretKeyRef:
      name: {{ ((($.Values.externalSecrets).encryptionSecret).existingSecret).name }}
      key: {{ ((($.Values.externalSecrets).encryptionSecret).existingSecret).passwordKey }}
  {{- else }}
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-%s" $.Release.Name "secrets"  }}
      key: encryption-secret
  {{- end }}
  {{- end }}
{{- $previousEncryption := (($.Values.encryptionSecretRotation).previousSecret) | default dict }}
{{- $previousEncryptionSecret := $previousEncryption.existingSecret | default dict }}
{{- $previousEncryptionSecretName := trim (toString ($previousEncryptionSecret.name | default "")) }}
{{- $previousEncryptionSecretFile := trim (toString ($previousEncryption.file | default "")) }}
{{- if and $previousEncryptionSecretName $previousEncryptionSecretFile }}
{{- fail "encryptionSecretRotation.previousSecret.existingSecret.name and encryptionSecretRotation.previousSecret.file are both set. Set only one: existingSecret.name for a Kubernetes Secret, or file for a mounted file path (ENCRYPTION_SECRET_PREVIOUS_FILE). See https://oneuptime.com/docs/self-hosted/secrets#rotate-encryption_secret" }}
{{- end }}
{{- if $previousEncryptionSecretName }}
# The key encryptionSecret replaces, while it is rotated (#12875): read, never written with.
- name: ENCRYPTION_SECRET_PREVIOUS
  valueFrom:
    secretKeyRef:
      name: {{ $previousEncryptionSecretName }}
      key: {{ $previousEncryptionSecret.passwordKey | default "encryption-secret" }}
{{- else if $previousEncryptionSecretFile }}
# The file holding the key encryptionSecret replaces, while it is rotated (#13039): read, never written with.
- name: ENCRYPTION_SECRET_PREVIOUS_FILE
  value: {{ include "oneuptime.envValue" $previousEncryptionSecretFile }}
{{- end }}

{{- /*
  A new server's first account, its admin (#1358, #12837): only a sign-up
  that holds the setup token (setup-token in <release>-secrets, or the
  operator's Secret, externalSecrets.setupToken) creates it, or OneUptime as
  it starts, from firstAdmin. Every pod that checks the token or writes the
  link to its log takes the same one. Both refs are optional: a pod still
  starts without the key (it then uses a token of its own, and writes the
  link to its log), and once the admin exists, its password's Secret can go.
*/}}
- name: ONEUPTIME_SETUP_TOKEN
  valueFrom:
    secretKeyRef:
      {{- if ((($.Values.externalSecrets).setupToken).existingSecret).name }}
      name: {{ ((($.Values.externalSecrets).setupToken).existingSecret).name }}
      key: {{ ((($.Values.externalSecrets).setupToken).existingSecret).passwordKey }}
      {{- else }}
      name: {{ printf "%s-%s" $.Release.Name "secrets" }}
      key: setup-token
      {{- end }}
      optional: true
{{- $firstAdmin := $.Values.firstAdmin | default dict }}
{{- if $firstAdmin.email }}
{{- if not (($firstAdmin.existingSecret).name) }}
{{- fail "firstAdmin.email is set, but firstAdmin.existingSecret.name is not, so OneUptime cannot create the admin account: its password comes from a Secret. Create one (kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>') and set firstAdmin.existingSecret.name to its name, or take firstAdmin.email out to create the account with the setup link." }}
{{- end }}
- name: ONEUPTIME_FIRST_ADMIN_EMAIL
  value: {{ include "oneuptime.envValue" $firstAdmin.email }}
- name: ONEUPTIME_FIRST_ADMIN_NAME
  value: {{ include "oneuptime.envValue" ($firstAdmin.name | default "") }}
- name: ONEUPTIME_FIRST_ADMIN_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ $firstAdmin.existingSecret.name }}
      key: {{ $firstAdmin.existingSecret.passwordKey | default "password" }}
      optional: true
{{- end }}
- name: DISABLE_SIGNUP
  value: {{ toString (default false $.Values.disableSignup) | quote }}

{{- /* enabled: whether OneUptime connects to the Altinity operator's ClickHouse, which it does not while migrateFrom moves it there before the cutover (oneuptime.clickhouse.onAltinity). */}}
{{- $chAltinity := set (deepCopy $.Values.clickhouseOperator.altinity) "enabled" (eq (include "oneuptime.clickhouse.onAltinity" $) "true") }}
- name: CLICKHOUSE_USER
  {{- if $chAltinity.enabled }}
  value: {{ include "oneuptime.envValue" ($chAltinity.auth.username | default "oneuptime") }}
  {{- else if $.Values.clickhouse.enabled }}
  value: {{ include "oneuptime.envValue" $.Values.clickhouse.auth.username }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.externalClickhouse.username }}
  {{- end }}

- name: CLICKHOUSE_IS_HOST_HTTPS
  {{- if or $chAltinity.enabled $.Values.clickhouse.enabled }}
  value: {{ false | squote }}
  {{- else if (($.Values.externalClickhouse.tls).enabled) }}
  {{- /* TLS to ClickHouse is HTTPS: with isHostHttps false, a CA went over plain HTTP, unused (#12856). */}}
  value: {{ true | squote }}
  {{- else }}
  value: {{ $.Values.externalClickhouse.isHostHttps | squote }}
  {{- end }}
- name: CLICKHOUSE_PASSWORD
  {{- if $chAltinity.enabled }}
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-clickhouse-altinity" $.Release.Name }}
        key: admin-password
  {{- else if $.Values.clickhouse.enabled }}
  valueFrom:
    secretKeyRef:
        {{- if .Values.clickhouse.auth.existingSecret.name }}
        name: {{ .Values.clickhouse.auth.existingSecret.name }}
        key: {{ .Values.clickhouse.auth.existingSecret.passwordKey }}
        {{- else }}
        name: {{ printf "%s-%s" $.Release.Name "clickhouse"  }}
        key: admin-password
        {{- end }}
  {{- else }}
  {{- with include "oneuptime.externalPasswordSecret" (dict "Path" "externalClickhouse" "Config" $.Values.externalClickhouse "Secret" (printf "%s-external-clickhouse" $.Release.Name)) }}
  valueFrom:
    secretKeyRef:
        {{- . | nindent 8 }}
  {{- end }}
  {{- end }}
- name: CLICKHOUSE_HOST
  {{- if $chAltinity.enabled }}
  value: {{ $.Release.Name }}-clickhouse-altinity.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
  {{- else if $.Values.clickhouse.enabled }}
  value: {{ $.Release.Name }}-clickhouse.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.externalClickhouse.host }}
  {{- end }}
- name: CLICKHOUSE_PORT
  {{- if $chAltinity.enabled }}
  value: {{ printf "%s" "8123" | squote }}
  {{- else if $.Values.clickhouse.enabled }}
  value: {{ printf "%s" $.Values.clickhouse.service.ports.http | squote }}
  {{- else }}
  value: {{ $.Values.externalClickhouse.port | quote }}
  {{- end }}
- name: CLICKHOUSE_DATABASE
  {{- if $chAltinity.enabled }}
  value: {{ $chAltinity.database | default "oneuptime" | squote }}
  {{- else if $.Values.clickhouse.enabled }}
  value: {{ printf "oneuptime" | squote}}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.externalClickhouse.database }}
  {{- end }}
# Cluster name. OneUptime's analytics schema ALWAYS runs as a sharded +
# replicated cluster (Distributed over local ReplicatedMergeTree, ON CLUSTER).
# The name must match the cluster defined in the ClickHouse config:
#   - operator path: the CHI cluster (clickhouseOperator.altinity.cluster.name);
#   - built-in StatefulSet: the "oneuptime" 1-node cluster + embedded Keeper in
#     clickhouse.configuration;
#   - external ClickHouse: the cluster you defined there (externalClickhouse.clusterName).
# The ConvertAnalyticsTablesToCluster data-migration converts any existing
# single-node data in place on boot.
- name: CLICKHOUSE_CLUSTER_NAME
  {{- if $chAltinity.enabled }}
  value: {{ $chAltinity.cluster.name | default "oneuptime" | squote }}
  {{- else if $.Values.clickhouse.enabled }}
  value: "oneuptime"
  {{- else }}
  value: {{ $.Values.externalClickhouse.clusterName | default "oneuptime" | squote }}
  {{- end }}
{{- if $chAltinity.enabled }}
{{- with $chAltinity.cluster.shardingKey }}
# Optional GLOBAL override of the Distributed sharding-key expression (default:
# each model's own key — cityHash64(traceId) for spans, the series for metrics).
- name: CLICKHOUSE_SHARDING_KEY
  value: {{ . | squote }}
{{- end }}
{{- end }}
{{- $chReadHost := "" }}
{{- $chReadPort := "" }}
{{- $chReadUsername := "" }}
{{- $chReadPassword := "" }}
{{- $chReadExistingSecret := dict }}
{{- if $chAltinity.enabled }}
{{- $altRead := $chAltinity.readReplica | default dict }}
{{- if $altRead.host }}
{{- $chReadHost = $altRead.host }}
{{- $chReadPort = $altRead.port | default "8123" }}
{{- end }}
{{- else if not $.Values.clickhouse.enabled }}
{{- $extChRead := ($.Values.externalClickhouse).readReplica | default dict }}
{{- if $extChRead.host }}
{{- $chReadHost = $extChRead.host }}
{{- $chReadPort = $extChRead.port | default $.Values.externalClickhouse.port | default "8123" }}
{{- $chReadUsername = $extChRead.username | default "" }}
{{- $chReadPassword = $extChRead.password | default "" }}
{{- $chReadExistingSecret = $extChRead.existingSecret | default dict }}
{{- end }}
{{- end }}
{{- if $chReadHost }}
- name: CLICKHOUSE_READ_HOST
  value: {{ include "oneuptime.envValue" $chReadHost }}
- name: CLICKHOUSE_READ_PORT
  value: {{ $chReadPort | quote }}
{{- if $chReadUsername }}
- name: CLICKHOUSE_READ_USERNAME
  value: {{ include "oneuptime.envValue" $chReadUsername }}
{{- end }}
{{- if $chReadExistingSecret.name }}
- name: CLICKHOUSE_READ_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ $chReadExistingSecret.name | quote }}
      key: {{ ($chReadExistingSecret.passwordKey | default "password") | quote }}
{{- else if $chReadPassword }}
- name: CLICKHOUSE_READ_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-%s" $.Release.Name "external-clickhouse" }}
      key: read-password
{{- end }}
{{- end }}


## CLICKHOUSE SSL BLOCK
{{- if or $chAltinity.enabled $.Values.clickhouse.enabled }}
# do nothing here.
{{- else }}
{{- if $.Values.externalClickhouse.tls.enabled }}
{{- /* TLS with no CA too, and the CA, certificate and key from a Secret of yours (#12856, _datastore-tls.tpl). */}}
{{ include "oneuptime.datastoreTls.env" (dict "Prefix" "CLICKHOUSE_TLS" "Material" (include "oneuptime.externalClickhouse.tlsMaterial" $ | fromYaml)) }}

{{- if $.Values.externalClickhouse.tls.ca }}
- name: CLICKHOUSE_TLS_CA
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-clickhouse"  }}
        key: tls-ca
{{- end }}

{{- if $.Values.externalClickhouse.tls.cert }}
- name: CLICKHOUSE_TLS_CERT
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-clickhouse"  }}
        key: tls-cert
{{- end }}

{{- if $.Values.externalClickhouse.tls.key }}
- name: CLICKHOUSE_TLS_KEY
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-clickhouse"  }}
        key: tls-key
{{- end }}
{{- end }}
{{- end }}




{{/*
  Cache / queue wiring.

  Every setting is emitted TWICE: once as VALKEY_*, and once as the REDIS_* name
  it used until 13.0.0, carrying the identical value. The app reads VALKEY_*
  and only falls back to REDIS_*, so for a matching image the second copy is
  dead weight -- it is here because `image.tag` is a documented pin (the
  production checklist tells you to set it), so a chart from after the rename
  routinely runs an app image from before it. Dropping the REDIS_* copy silently
  points those pods at the "redis" default hostname instead.
*/}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml }}
{{- $externalValkey := include "oneuptime.externalValkey" . | fromYaml }}

{{- $valkeyHost := ternary (printf "%s-valkey-master.%s.svc.%s" $.Release.Name $.Release.Namespace $.Values.global.clusterDomain) (toString ($externalValkey.host | default "")) $valkey.enabled }}
{{- $valkeyPort := ternary (include "oneuptime.valkey.port" .) (toString ($externalValkey.port | default "")) $valkey.enabled }}
{{- $valkeyDb := ternary "0" (toString ($externalValkey.database | default "")) $valkey.enabled }}
{{- $valkeyUsername := ternary "default" (toString ($externalValkey.username | default "")) $valkey.enabled }}
{{- $valkeyIpFamily := ternary (toString ($valkey.ipFamily | default "")) (toString ($externalValkey.ipFamily | default "")) $valkey.enabled }}

{{- range $name := (list "VALKEY" "REDIS") }}
- name: {{ $name }}_HOST
  value: {{ include "oneuptime.envValue" $valkeyHost }}
- name: {{ $name }}_PORT
  value: {{ $valkeyPort | quote }}
- name: {{ $name }}_PASSWORD
  {{- if $valkey.enabled }}
  valueFrom:
    secretKeyRef:
      {{- if $valkey.auth.existingSecret.name }}
      name: {{ $valkey.auth.existingSecret.name }}
      key: {{ $valkey.auth.existingSecret.passwordKey }}
      {{- else }}
      name: {{ $.Release.Name }}-valkey
      key: valkey-password
      {{- end }}
  {{- else }}
  {{- with include "oneuptime.externalPasswordSecret" (dict "Path" "externalValkey" "Config" $externalValkey "Secret" (printf "%s-external-valkey" $.Release.Name)) }}
  valueFrom:
    secretKeyRef:
        {{- . | nindent 8 }}
  {{- end }}
  {{- end }}
- name: {{ $name }}_IP_FAMILY
  value: {{ $valkeyIpFamily | quote }}
- name: {{ $name }}_DB
  value: {{ $valkeyDb | quote }}
- name: {{ $name }}_USERNAME
  value: {{ include "oneuptime.envValue" $valkeyUsername }}

## CACHE TLS BLOCK -- only an external cache can carry certificates.
{{- if not $valkey.enabled }}
{{- if $externalValkey.tls.enabled }}
{{- /* TLS with no CA too, and the CA, certificate and key from a Secret of yours (#12856, _datastore-tls.tpl). */}}
{{ include "oneuptime.datastoreTls.env" (dict "Prefix" (printf "%s_TLS" $name) "Material" (include "oneuptime.externalValkey.tlsMaterial" $ | fromYaml)) }}

{{- if $externalValkey.tls.ca }}
- name: {{ $name }}_TLS_CA
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-valkey"  }}
        key: tls-ca
{{- end }}

{{- if $externalValkey.tls.cert }}
- name: {{ $name }}_TLS_CERT
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-valkey"  }}
        key: tls-cert
{{- end }}

{{- if $externalValkey.tls.key }}
- name: {{ $name }}_TLS_KEY
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-valkey"  }}
        key: tls-key
{{- end }}
{{- end }}
{{- $sentinel := $externalValkey.sentinel | default dict }}
{{- if $sentinel.enabled }}
{{- $sentinelNodes := $sentinel.nodes }}
{{- $sentinelList := "" }}
{{- if kindIs "slice" $sentinelNodes }}
{{- $sentinelList = join "," $sentinelNodes }}
{{- else }}
{{- $sentinelList = trim (toString (default "" $sentinelNodes)) }}
{{- end }}
{{- $sentinelMaster := trim (toString (default "" $sentinel.masterName)) }}
{{- if not $sentinelList }}
{{- fail "externalValkey.sentinel.enabled is true, but externalValkey.sentinel.nodes is empty. Set externalValkey.sentinel.nodes to your Sentinel endpoints (e.g. [\"sentinel-0:26379\", \"sentinel-1:26379\", \"sentinel-2:26379\"])." }}
{{- end }}
{{- if not $sentinelMaster }}
{{- fail "externalValkey.sentinel.enabled is true, but externalValkey.sentinel.masterName is empty. Set externalValkey.sentinel.masterName to the Sentinel primary group name (e.g. \"mymaster\")." }}
{{- end }}
- name: {{ $name }}_SENTINELS
  value: {{ include "oneuptime.envValue" $sentinelList }}
- name: {{ $name }}_SENTINEL_NAME
  value: {{ include "oneuptime.envValue" $sentinelMaster }}
{{- if (($sentinel.existingSecret).name) }}
- name: {{ $name }}_SENTINEL_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ $sentinel.existingSecret.name | quote }}
      key: {{ ($sentinel.existingSecret.passwordKey | default "sentinel-password") | quote }}
{{- else if $sentinel.password }}
- name: {{ $name }}_SENTINEL_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-%s" $.Release.Name "external-valkey" }}
      key: sentinel-password
{{- end }}
{{- if and ($externalValkey.tls).enabled ($externalValkey.tls).sentinelMode }}
- name: {{ $name }}_TLS_SENTINEL_MODE
  value: "true"
{{- end }}
{{- end }}
{{- end }}
{{- end }}

{{- /*
  The queue Valkey: the chart's own (valkey.queue) or one of yours
  (externalValkey.queue). The app reads VALKEY_QUEUE_* (REDIS_QUEUE_* as the
  fallback, as for the cache) and puts BullMQ, and the payloads queued jobs
  read, on that connection; with neither set they share the cache's. The TLS
  settings above apply to both connections, so the chart's own queue Valkey,
  which speaks no TLS, cannot sit beside an external cache that requires it.
*/}}
{{- $queueValkey := include "oneuptime.valkeyQueue" . | fromYaml }}
{{- $externalQueue := $externalValkey.queue | default dict }}
{{- $externalQueueSentinel := $externalQueue.sentinel | default dict }}
{{- $externalQueueSet := or $externalQueue.host $externalQueueSentinel.enabled }}
{{- if and $queueValkey.enabled $externalQueueSet }}
{{- fail "valkey.queue.enabled and externalValkey.queue are both set. Choose one queue Valkey: the chart's own (valkey.queue.enabled) or yours (externalValkey.queue)." }}
{{- end }}
{{- if and $queueValkey.enabled (not $valkey.enabled) (($externalValkey.tls).enabled) }}
{{- fail "valkey.queue.enabled runs a queue Valkey without TLS, but externalValkey.tls is on, and the app uses the cache's TLS settings for the queue connection too, so it could not connect. Use a queue Valkey of your own with TLS instead (externalValkey.queue)." }}
{{- end }}
{{- if and $externalQueueSentinel.enabled (not $externalQueueSentinel.nodes) }}
{{- fail "externalValkey.queue.sentinel.enabled is true, but externalValkey.queue.sentinel.nodes is empty. Set it to your Sentinel endpoints (e.g. [\"sentinel-0:26379\", \"sentinel-1:26379\"])." }}
{{- end }}
{{- if and $externalQueueSentinel.enabled (not (trim (toString (default "" $externalQueueSentinel.masterName)))) }}
{{- fail "externalValkey.queue.sentinel.enabled is true, but externalValkey.queue.sentinel.masterName is empty. Set it to the Sentinel primary group name (e.g. \"mymaster\")." }}
{{- end }}
{{- $queuePorts := (($queueValkey.master).service).ports | default dict }}
{{- range $name := (list "VALKEY" "REDIS") }}
{{- if $queueValkey.enabled }}
- name: {{ $name }}_QUEUE_HOST
  value: {{ include "oneuptime.envValue" (printf "%s-valkey-queue-master.%s.svc.%s" $.Release.Name $.Release.Namespace $.Values.global.clusterDomain) }}
- name: {{ $name }}_QUEUE_PORT
  value: {{ $queuePorts.redis | default $queuePorts.valkey | default "6379" | toString | quote }}
- name: {{ $name }}_QUEUE_PASSWORD
  valueFrom:
    secretKeyRef:
      {{- if $queueValkey.auth.existingSecret.name }}
      name: {{ $queueValkey.auth.existingSecret.name }}
      key: {{ $queueValkey.auth.existingSecret.passwordKey }}
      {{- else }}
      name: {{ $.Release.Name }}-valkey-queue
      key: valkey-password
      {{- end }}
- name: {{ $name }}_QUEUE_DB
  value: "0"
- name: {{ $name }}_QUEUE_USERNAME
  value: "default"
{{- else if $externalQueueSet }}
{{- if $externalQueue.host }}
- name: {{ $name }}_QUEUE_HOST
  value: {{ include "oneuptime.envValue" (toString $externalQueue.host) }}
{{- end }}
{{- if $externalQueue.port }}
- name: {{ $name }}_QUEUE_PORT
  value: {{ $externalQueue.port | toString | quote }}
{{- end }}
{{- with include "oneuptime.externalPasswordSecret" (dict "Path" "externalValkey.queue" "Config" $externalQueue "Secret" (printf "%s-external-valkey-queue" $.Release.Name)) }}
- name: {{ $name }}_QUEUE_PASSWORD
  valueFrom:
    secretKeyRef:
      {{- . | nindent 6 }}
{{- end }}
{{- if not (kindIs "invalid" $externalQueue.database) }}
{{- if ne (toString $externalQueue.database) "" }}
- name: {{ $name }}_QUEUE_DB
  value: {{ $externalQueue.database | toString | quote }}
{{- end }}
{{- end }}
{{- if $externalQueue.username }}
- name: {{ $name }}_QUEUE_USERNAME
  value: {{ include "oneuptime.envValue" (toString $externalQueue.username) }}
{{- end }}
{{- if $externalQueueSentinel.enabled }}
{{- $queueSentinelNodes := $externalQueueSentinel.nodes }}
- name: {{ $name }}_QUEUE_SENTINELS
  value: {{ include "oneuptime.envValue" (ternary (join "," $queueSentinelNodes) (toString $queueSentinelNodes) (kindIs "slice" $queueSentinelNodes)) }}
- name: {{ $name }}_QUEUE_SENTINEL_NAME
  value: {{ include "oneuptime.envValue" (trim (toString $externalQueueSentinel.masterName)) }}
{{- if (($externalQueueSentinel.existingSecret).name) }}
- name: {{ $name }}_QUEUE_SENTINEL_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ $externalQueueSentinel.existingSecret.name | quote }}
      key: {{ ($externalQueueSentinel.existingSecret.passwordKey | default "sentinel-password") | quote }}
{{- else if $externalQueueSentinel.password }}
- name: {{ $name }}_QUEUE_SENTINEL_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ printf "%s-%s" $.Release.Name "external-valkey-queue" }}
      key: sentinel-password
{{- end }}
{{- end }}
{{- end }}
{{- end }}

# Postgres configuration
{{- /* enabled: whether OneUptime connects to CloudNativePG, which it does not while migrateFrom moves the data there before the cutover (oneuptime.postgres.onCnpg). */}}
{{- $cnpg := set (deepCopy $.Values.postgresOperator.cnpg) "enabled" (eq (include "oneuptime.postgres.onCnpg" $) "true") }}
{{- $pgbouncerEnabled := eq (include "oneuptime.pgbouncer.enabled" (dict "Values" $.Values)) "true" }}

- name: DATABASE_HOST
  {{- if and $pgbouncerEnabled (not $.DirectPostgres) }}
  value: {{ $.Release.Name }}-pgbouncer.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
  {{- else if $cnpg.enabled }}
  value: {{ $.Release.Name }}-postgresql-cnpg-rw.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
  {{- else if $.Values.postgresql.enabled }}
  value: {{ $.Release.Name }}-postgresql.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.externalPostgres.host }}
  {{- end }}
- name: DATABASE_PORT
  {{- if and $pgbouncerEnabled (not $.DirectPostgres) }}
  value: {{ $.Values.pgbouncer.service.port | quote }}
  {{- else if $cnpg.enabled }}
  value: '5432'
  {{- else if $.Values.postgresql.enabled }}
  value: {{ printf "%s" $.Values.postgresql.primary.service.ports.postgresql | squote }}
  {{- else }}
  value: {{ $.Values.externalPostgres.port | quote }}
  {{- end }}
{{- /* Behind PgBouncer: Health > Capacity reads its pools (#12913, PgBouncerPools). */}}
{{- if and $pgbouncerEnabled (not $.DirectPostgres) }}
- name: DATABASE_POOLER
  value: "pgbouncer"
{{- end }}
{{- if not $.DirectPostgres }}
{{- if $cnpg.enabled }}
{{- $cnpgReadReplica := $cnpg.readReplica | default dict }}
{{- $cnpgReadEnabled := gt (int (include "oneuptime.cnpg.instances" $)) 1 }}
{{- if kindIs "bool" $cnpgReadReplica.enabled }}
{{- $cnpgReadEnabled = $cnpgReadReplica.enabled }}
{{- end }}
{{- if $cnpgReadEnabled }}
- name: DATABASE_READ_REPLICA_HOST
  value: {{ $.Release.Name }}-postgresql-cnpg-ro.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}
- name: DATABASE_READ_REPLICA_PORT
  value: '5432'
{{- end }}
{{- else if not $.Values.postgresql.enabled }}
{{- $extPgRead := ($.Values.externalPostgres).readReplica | default dict }}
{{- if $extPgRead.host }}
- name: DATABASE_READ_REPLICA_HOST
  value: {{ include "oneuptime.envValue" $extPgRead.host }}
- name: DATABASE_READ_REPLICA_PORT
  value: {{ ($extPgRead.port | default $.Values.externalPostgres.port | default "5432") | quote }}
{{- end }}
{{- end }}
{{- end }}
- name: DATABASE_USERNAME
  {{- if or $cnpg.enabled $.Values.postgresql.enabled }}
  value: postgres
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.externalPostgres.username }}
  {{- end }}
- name: DATABASE_PASSWORD
  {{- if $cnpg.enabled }}
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-postgresql-cnpg-superuser" $.Release.Name }}
        key: password
  {{- else if $.Values.postgresql.enabled }}
  {{- $pgExistingSecret := include "oneuptime.postgresql.existingSecretName" $ }}
  valueFrom:
    secretKeyRef:
        {{- if $pgExistingSecret }}
        name: {{ $pgExistingSecret }}
        key: {{ include "oneuptime.postgresql.existingSecretPasswordKey" $ }}
        {{- else }}
        name: {{ printf "%s-%s" $.Release.Name "postgresql"  }}
        key: postgres-password
        {{- end }}
  {{- else }}
  {{- with include "oneuptime.externalPasswordSecret" (dict "Path" "externalPostgres" "Config" $.Values.externalPostgres "Secret" (printf "%s-external-postgres" $.Release.Name)) }}
  valueFrom:
    secretKeyRef:
        {{- . | nindent 8 }}
  {{- end }}
  {{- end }}
{{- if and .PostgresPasswordFile (include "oneuptime.postgres.passwordSecret" $) }}
# The same Secret, mounted as a file the kubelet keeps current
# (oneuptime.postgres.passwordFile.volume): read for every new connection, so a
# rotated password is used without a restart.
- name: DATABASE_PASSWORD_FILE
  value: {{ include "oneuptime.postgres.passwordFile.path" $ | quote }}
{{- end }}
{{- if and .EnterpriseLicenseTokenFile (include "oneuptime.enterpriseLicense.offlineToken.secret" $) }}
# Declarative offline Enterprise license token mounted from a Kubernetes Secret
# (oneuptime.enterpriseLicense.offlineToken.volume): re-read on the 60s cache
# refresh cycle so Secret updates rotate or renew the license without restarts.
- name: ENTERPRISE_LICENSE_TOKEN_FILE
  value: {{ include "oneuptime.enterpriseLicense.offlineToken.path" $ | quote }}
{{- end }}
- name: DATABASE_NAME
  {{- if $cnpg.enabled }}
  value: {{ include "oneuptime.envValue" ($cnpg.database | default "oneuptimedb") }}
  {{- else if $.Values.postgresql.enabled }}
  value: {{ include "oneuptime.envValue" $.Values.postgresql.auth.database }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.externalPostgres.database }}
  {{- end }}
{{- /* The size of PostgreSQL's volume, for OneUptime Health (#12766, _postgres-volume.tpl). */}}
{{- include "oneuptime.postgres.volume.env" $ }}
{{- if .DatabaseMaxOpenConnections }}
# Per-pod node-postgres pool ceiling. Resolved per service at the call site
# (service override | deployment.databaseMaxOpenConnections | unset). Unset
# falls back to the app's built-in default (50). Lower this to make a
# connection-pooled / capped backend (e.g. pgbouncer in session mode, or a
# managed DB) effective — see HelmChart/Docs/Postgres.md.
- name: DATABASE_MAX_OPEN_CONNECTIONS
  value: {{ .DatabaseMaxOpenConnections | quote }}
{{- end }}
{{- if and $.Values.migrate.enabled (not $.DirectPostgres) }}
# A dedicated migrate Job owns schema + data migrations, so runtime pods must
# NOT run them on boot — this keeps the migrations' session advisory locks
# (schema, data and startup) off the pooled runtime connection, which is what
# makes pgbouncer transaction-mode pooling safe (migrate-on-boot-guard.yaml).
# (The migrate Job sets DirectPostgres, so it is excluded here and runs
# migrations itself.)
- name: RUN_DATABASE_MIGRATIONS_ON_BOOT
  value: "false"
# Nor do they start on a schema older than their code: each waits at boot for
# the migrate Job to apply the schema migrations it needs
# (migrate.runtimeWaitTimeoutSeconds). Except when migrate.hook makes the Job
# a post-install hook, or a post-upgrade one in an upgrade that brings the
# database (oneuptime.migrate.hook): it runs only after these pods exist (after
# they are ready, under `helm install --wait` and Argo CD), so they must not
# wait for it.
{{- if include "oneuptime.migrate.runsAfterRelease" $ }}
- name: DATABASE_MIGRATION_WAIT_TIMEOUT_MS
  value: "0"
{{- else if not (kindIs "invalid" $.Values.migrate.runtimeWaitTimeoutSeconds) }}
- name: DATABASE_MIGRATION_WAIT_TIMEOUT_MS
  value: {{ mul (int $.Values.migrate.runtimeWaitTimeoutSeconds) 1000 | quote }}
{{- end }}
{{- end }}
{{- if not $.Values.migrate.enabled }}
# Each pod applies the schema migrations as it starts (migrate.enabled: false),
# so each has the backup an upgrade takes before them as the Job would (#12908).
{{ include "oneuptime.env.preUpgradeBackup" $ | trim }}
{{- end }}


## DATABASE SSL BLOCK
{{- if or $cnpg.enabled $.Values.postgresql.enabled (and $pgbouncerEnabled (not $.DirectPostgres)) }}
# do nothing here. (With pgbouncer in front, the app -> pgbouncer hop is
# in-cluster plaintext; pgbouncer originates TLS to the backend instead. A
# DirectPostgres consumer — the migrate Job — falls through to the external
# SSL env below so it can talk TLS straight to a managed backend.)
{{- else }}
{{- if $.Values.externalPostgres.ssl.enabled }}
{{- /* TLS with no CA too, the CA, certificate and key from a Secret of yours, and whether the certificate is checked (#12856, _datastore-tls.tpl). */}}
{{ include "oneuptime.datastoreTls.env" (dict "Prefix" "DATABASE_SSL" "Material" (include "oneuptime.externalPostgres.tlsMaterial" $ | fromYaml)) }}
- name: DATABASE_SSL_REJECT_UNAUTHORIZED
  value: {{ include "oneuptime.externalPostgres.sslVerify" $ | quote }}

{{- if $.Values.externalPostgres.ssl.ca }}
- name: DATABASE_SSL_CA
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-postgres"  }}
        key: ssl-ca
{{- end }}

{{- if $.Values.externalPostgres.ssl.cert }}
- name: DATABASE_SSL_CERT
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-postgres"  }}
        key: ssl-cert
{{- end }}

{{- if $.Values.externalPostgres.ssl.key }}
- name: DATABASE_SSL_KEY
  valueFrom:
    secretKeyRef:
        name: {{ printf "%s-%s" $.Release.Name "external-postgres"  }}
        key: ssl-key
{{- end }}

{{- end }}
{{- end }}

## DATABASE SSL ENDS HERE

{{- if not $.WithoutIntegrations }}
{{- /* From billing.existingSecret, else from <release>-integrations when set (#12865). */}}
- name: BILLING_PRIVATE_KEY
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" ($.Values.billing).existingSecret "KeyOf" "privateKeyKey" "Key" "privateKey") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "BILLING_PRIVATE_KEY" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.billing.privateKey }}
  {{- end }}
  {{- end }}

- name: BILLING_WEBHOOK_SECRET
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" ($.Values.billing).existingSecret "KeyOf" "webhookSecretKey" "Key" "webhookSecret") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "BILLING_WEBHOOK_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ include "oneuptime.envValue" $.Values.billing.webhookSecret }}
  {{- end }}
  {{- end }}
{{- include "oneuptime.integrations.revisionEnv" (dict "Inline" $integrations) }}
{{- else }}
{{- /* The nginx gateway reads two of them: the exporter's headers (oneuptime.env.common) and the Let's Encrypt account key. */}}
{{- include "oneuptime.integrations.revisionEnv" (dict "Inline" $integrations "Names" (list "OPENTELEMETRY_EXPORTER_OTLP_HEADERS" "LETS_ENCRYPT_ACCOUNT_KEY")) }}
{{- end }}

- name: DISABLE_AUTOMATIC_INCIDENT_CREATION
  value: {{ $.Values.incidents.disableAutomaticCreation | squote }}

- name: DISABLE_AUTOMATIC_ALERT_CREATION
  value: {{ $.Values.alerts.disableAutomaticCreation | squote }}

- name: DISABLE_TELEMETRY_INGESTION
  value: {{ default false $.Values.telemetry.disableIngestion | squote }}

{{- /*
  When a project's telemetry, or everyone's, is answered 429 for the queue's
  sake (TelemetryIngestShedding): every pod that takes telemetry decides it,
  so every pod reads the same block. Read through `dig` so a values file
  written before these keys existed still renders, and `int64` so a large
  number is not written in exponent form.
*/}}
- name: TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT
  value: {{ dig "projectQueueLimit" 10000 ($.Values.telemetry | default dict) | int64 | squote }}

- name: TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT
  value: {{ dig "valkeyMemoryLimitPercent" 85 ($.Values.telemetry | default dict) | int64 | squote }}

{{- /*
  Session replay (#12877): the app answers the recorders, the ingest pods
  take their uploads and the worker stores them, so every pod reads the same
  block. Off unless sessionReplay.enabledByDefault is true, as Docker
  Compose's config.env and the code ship it. Read through `dig` so a values
  file written before the block existed still renders, and `int64` so a
  large number is not written in exponent form. An extraEnv entry of the
  same name comes after these, and wins.
*/}}
{{- $sessionReplay := ($.Values.sessionReplay | default dict) }}
- name: SESSION_REPLAY_ENABLED_BY_DEFAULT
  value: {{ include "oneuptime.envValue" (dig "enabledByDefault" false $sessionReplay) }}

- name: SESSION_REPLAY_INGEST_ENABLED
  value: {{ include "oneuptime.envValue" (dig "ingestEnabled" true $sessionReplay) }}

- name: SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY
  value: {{ dig "maxBytesPerProjectPerDay" 1073741824 $sessionReplay | int64 | squote }}

- name: SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE
  value: {{ dig "maxChunksPerProjectPerMinute" 20000 $sessionReplay | int64 | squote }}

- name: SESSION_REPLAY_DEBUG
  value: {{ include "oneuptime.envValue" (dig "debug" false $sessionReplay) }}

- name: SESSION_REPLAY_TRUSTED_GEO_HEADER
  value: {{ include "oneuptime.envValue" (dig "trustedGeoHeader" "" $sessionReplay) }}

- name: SESSION_REPLAY_INLINE_STAGING_MAX_BYTES
  value: {{ dig "inlineStagingMaxBytes" 65536 $sessionReplay | int64 | squote }}

- name: SESSION_REPLAY_WORKER_CONCURRENCY
  value: {{ dig "workerConcurrency" 20 $sessionReplay | int64 | squote }}

{{- /*
  The products every project offers as the server starts (#6815): a starting
  value for Admin Dashboard > Settings > Products, which wins once saved.
*/}}
- name: SERVER_PRODUCTS
  value: {{ default "everything" (($.Values.products | default dict).onThisServer) | squote }}

{{- /*
  Where the server sends its people for help (#10938): each seeds Admin
  Dashboard > Settings > Help and Support while nothing is saved there yet,
  checked as the page checks it. The page holds the settings from then on,
  and a restart never overwrites a change made there. Empty leaves a setting
  on OneUptime's default; true and false read as shown and hidden.
*/}}
{{- $helpAndSupport := ($.Values.helpAndSupport | default dict) }}
- name: HELP_AND_SUPPORT_SUPPORT_EMAIL
  value: {{ include "oneuptime.envValue" $helpAndSupport.supportEmail }}
- name: HELP_AND_SUPPORT_CHAT
  value: {{ include "oneuptime.envValue" $helpAndSupport.chat }}
- name: HELP_AND_SUPPORT_REQUEST_DEMO
  value: {{ include "oneuptime.envValue" $helpAndSupport.requestDemo }}
- name: HELP_AND_SUPPORT_GIVE_FEEDBACK
  value: {{ include "oneuptime.envValue" $helpAndSupport.giveFeedback }}
- name: HELP_AND_SUPPORT_HELP_LINK
  value: {{ include "oneuptime.envValue" $helpAndSupport.helpLink }}
- name: HELP_AND_SUPPORT_GITHUB
  value: {{ include "oneuptime.envValue" $helpAndSupport.gitHub }}
- name: HELP_AND_SUPPORT_MOBILE_APP
  value: {{ include "oneuptime.envValue" $helpAndSupport.mobileApp }}
- name: HELP_AND_SUPPORT_INVITE_MESSAGE
  value: {{ include "oneuptime.envValue" $helpAndSupport.inviteMessage }}

{{- /*
  ClickHouse's disk (#12783): each sets the ClickHouse page of OneUptime
  Health once, when the server is new - its notifications, on unless set to
  false, and automatic pruning, off unless set to true - checked as the page
  checks it. The page holds the settings from then on. Empty keeps a setting
  on OneUptime's default.
*/}}
{{- $clickhouseCapacity := ($.Values.clickhouseCapacity | default dict) }}
{{- $clickhouseCapacityNotifications := ($clickhouseCapacity.notifications | default dict) }}
{{- $clickhouseCapacityPruning := ($clickhouseCapacity.pruning | default dict) }}
- name: CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED
  value: {{ include "oneuptime.envValue" $clickhouseCapacityNotifications.enabled }}
- name: CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT
  value: {{ include "oneuptime.envValue" $clickhouseCapacityNotifications.thresholdPercent }}
- name: CLICKHOUSE_DATA_PRUNING_ENABLED
  value: {{ include "oneuptime.envValue" $clickhouseCapacityPruning.enabled }}
- name: CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT
  value: {{ include "oneuptime.envValue" $clickhouseCapacityPruning.thresholdPercent }}
- name: CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT
  value: {{ include "oneuptime.envValue" $clickhouseCapacityPruning.targetPercent }}

- name: DISABLE_UPDATE_CHECK
  value: {{ default false $.Values.updateCheck.disabled | squote }}

- name: LATEST_RELEASE_CHECK_URL
  value: {{ default "" $.Values.updateCheck.url | quote }}

- name: SECURITY_ADVISORIES_CHECK_URL
  value: {{ default "" (($.Values.updateCheck).securityAdvisoriesUrl) | quote }}

{{- /* The release channel the update check follows (#12895): updateCheck.channel, else the one image.tag names, as APP_TAG does for Docker Compose. */}}
- name: UPDATE_CHANNEL
  value: {{ default (toString (default "release" $.Values.image.tag)) (($.Values.updateCheck).channel) | quote }}

- name: DISABLE_INSTANCE_CHECK_IN
  value: {{ default false (($.Values.instanceCheckIn).disabled) | squote }}

{{/*
  The heartbeat someone outside OneUptime watches: a URL the workers call
  every minute while OneUptime is well. Empty: no call is made.
*/}}
- name: SELF_HEARTBEAT_URL
  value: {{ default "" (($.Values.selfMonitoring).heartbeatUrl) | quote }}

{{/*
  Keep Forgejo, Gitea and Git repositories off global Runners (as OneUptime
  Cloud does), and the GitLab ones GitLab makes no short-lived token for, for a
  self-hosted install that serves several tenants whose code must stay apart.
  Their AI code fixes then need one of the project's own Runners
  (Types/Runner/GlobalRunnerRepositoryTokens).
*/}}
- name: GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY
  value: {{ ternary "true" "false" (default false (($.Values.globalRunner).codeFixGitHubOnly)) | squote }}

{{/*
  trustedProxyHops when set, 0 included (Helm's default treats 0 as empty, and
  0 is a meaningful setting here: ignore X-Forwarded-For, use the connecting
  address); otherwise what the way people come in needs: 1 for the chart's
  gateway alone, more behind an ingress controller (oneuptime.trustedProxyHops,
  in _edge.tpl).
*/}}
- name: TRUSTED_PROXY_HOPS
  value: {{ include "oneuptime.trustedProxyHops" (dict "Values" $.Values "Release" $.Release) | squote }}

{{/*
  The headers a CDN or load balancer in front writes the visitor's country,
  region and city into, which security emails read to say roughly where a
  request came from. Empty, the default, reads none.
*/}}
- name: TRUSTED_GEO_COUNTRY_HEADER
  value: {{ default "" (($.Values.trustedGeoHeaders).country) | quote }}

- name: TRUSTED_GEO_REGION_HEADER
  value: {{ default "" (($.Values.trustedGeoHeaders).region) | quote }}

- name: TRUSTED_GEO_CITY_HEADER
  value: {{ default "" (($.Values.trustedGeoHeaders).city) | quote }}

{{/*
  On-call calendar feeds: the kill switch and the fixed-window rate limits for
  the token-in-URL .ics routes. `default` is safe on the limits because 0 is
  not a valid value for any of them (the app falls back to its default too).
*/}}
- name: DISABLE_ON_CALL_CALENDAR_FEED
  value: {{ default false $.Values.onCallCalendarFeed.disabled | squote }}

- name: ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS
  value: {{ default 60 $.Values.onCallCalendarFeed.rateLimit.windowSeconds | squote }}

- name: ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW
  value: {{ default 60 $.Values.onCallCalendarFeed.rateLimit.perTokenPerWindow | squote }}

- name: ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW
  value: {{ default 3000 $.Values.onCallCalendarFeed.rateLimit.perIpPerWindow | squote }}

{{/*
  OAuth sign-in for the MCP server: the kill switch, and the switch for
  instances that cannot fetch a client's metadata document. Read through
  `dig` so a values file written before these keys existed still renders.
*/}}
- name: DISABLE_MCP_OAUTH
  value: {{ dig "disabled" false ($.Values.mcpOAuth | default dict) | squote }}

- name: DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS
  value: {{ dig "disableClientIdMetadataDocuments" false ($.Values.mcpOAuth | default dict) | squote }}

{{/*
  Outbound timeouts (ms) when OneUptime AI connects to External MCP servers
  (issue #13148). Read through `dig` so a values file written before these keys
  existed still renders, and `int64` so values >= 1e6 never print in exponent
  form. Emitted in oneuptime.env.runtime so both app (Incident AI / Ask AI) and
  worker (autonomous investigations & remediation) read the same limits.
*/}}
- name: EXTERNAL_MCP_CONNECT_TIMEOUT_MS
  value: {{ dig "connectTimeoutInMs" 20000 ($.Values.externalMcp | default dict) | int64 | squote }}

- name: EXTERNAL_MCP_LIST_TIMEOUT_MS
  value: {{ dig "listTimeoutInMs" 30000 ($.Values.externalMcp | default dict) | int64 | squote }}

- name: EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS
  value: {{ dig "toolCallTimeoutInMs" 300000 ($.Values.externalMcp | default dict) | int64 | squote }}

{{/*
  Source map ingestion and resolution limits. `default` is safe on all of
  these because 0 is not a valid value for any of them -- the app falls back
  to its own default too -- and every one is clamped app-side, so a value the
  chart cannot honour is narrowed rather than silently ignored.

  `int64` before quoting is NOT decoration. Helm parses values.yaml through
  JSON, so a number arrives as a float64, and Go prints a float64 above 1e6 in
  exponent form: the 52428800 an operator wrote in a values file would reach
  the container as '5.24288e+07'. The same value passed with --set goes
  through strvals as an int64 and renders plainly, so without this the env var
  depends on HOW it was set, not what it was set to. Node's Number() happens
  to accept exponent notation, which is the only reason that was not already a
  bug -- and not a property to rely on.
*/}}
- name: SOURCE_MAP_MAX_MAPS_PER_RELEASE
  value: {{ default 1000 $.Values.sourceMaps.maxMapsPerRelease | int64 | squote }}

- name: SOURCE_MAP_MAX_FILES_PER_REQUEST
  value: {{ default 50 $.Values.sourceMaps.maxFilesPerRequest | int64 | squote }}

- name: SOURCE_MAP_MAX_FILE_SIZE_BYTES
  value: {{ default 52428800 $.Values.sourceMaps.maxFileSizeBytes | int64 | squote }}

- name: SOURCE_MAP_MAX_BYTES_PER_RESOLVE
  value: {{ default 536870912 $.Values.sourceMaps.maxBytesPerResolve | int64 | squote }}

- name: SOURCE_MAP_RETENTION_DAYS
  value: {{ default 90 $.Values.sourceMaps.retentionDays | int64 | squote }}

{{/*
  What a grouped Incoming Request monitor keeps waiting to be evaluated, and
  how many requests one job evaluates (#10652). The endpoint applies the
  first two as it keeps each request, and the queue's workers the third, so
  every pod reads the same block. Read through `dig` so a values file written
  before these keys existed still renders, and `int64` for the reason above.
  The schema holds each to its bounds; the app refuses a value outside them
  too, and uses its default.
*/}}
- name: INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR
  value: {{ dig "maxPendingRequestsPerMonitor" 1000 ($.Values.incomingRequests | default dict) | int64 | squote }}

- name: INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR
  value: {{ dig "maxPendingMegabytesPerMonitor" 16 ($.Values.incomingRequests | default dict) | int64 | squote }}

- name: INCOMING_REQUEST_MAX_REQUESTS_PER_JOB
  value: {{ dig "maxRequestsPerJob" 100 ($.Values.incomingRequests | default dict) | int64 | squote }}

- name: WORKFLOW_SCRIPT_TIMEOUT_IN_MS
  value: {{ $.Values.script.workflowScriptTimeoutInMs | squote }}

- name: WORKFLOW_TIMEOUT_IN_MS
  value: {{ $.Values.script.workflowTimeoutInMs | squote }}

- name: AVERAGE_SPAN_ROW_SIZE_IN_BYTES
  value: {{ $.Values.billing.telemetry.averageSpanRowSizeInBytes | quote }}

- name: AVERAGE_LOG_ROW_SIZE_IN_BYTES
  value: {{ $.Values.billing.telemetry.averageLogRowSizeInBytes | quote }}

- name: AVERAGE_METRIC_ROW_SIZE_IN_BYTES
  value: {{ $.Values.billing.telemetry.averageMetricRowSizeInBytes | quote }}
- name: AVERAGE_EXCEPTION_ROW_SIZE_IN_BYTES
  value: {{ $.Values.billing.telemetry.averageExceptionRowSizeInBytes | quote }}

- name: AVERAGE_PROFILE_ROW_SIZE_IN_BYTES
  value: {{ $.Values.billing.telemetry.averageProfileRowSizeInBytes | quote }}

- name: AVERAGE_PROFILE_SAMPLE_ROW_SIZE_IN_BYTES
  value: {{ $.Values.billing.telemetry.averageProfileSampleRowSizeInBytes | quote }}

- name: ENABLE_QUEUE_DASHBOARD
  value: {{ ternary "true" "false" (default false $.Values.queueDashboard.enabled) | squote }}

{{- /* The queue dashboard's path is the worker's, never the nginx gateway's to read (#12865). */}}
{{- if not $.WithoutIntegrations }}

- name: QUEUE_DASHBOARD_SECRET
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" $.Values.queueDashboard.existingSecret "KeyOf" "secretKey" "Key" "secret") }}
  {{- . | nindent 2 }}
  {{- else }}
  {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "QUEUE_DASHBOARD_SECRET" "Optional" $.IntegrationsOptional) }}
  {{- . | nindent 2 }}
  {{- else }}
  value: {{ default "" $.Values.queueDashboard.secret | quote }}
  {{- end }}
  {{- end }}
{{- end }}

{{- include "oneuptime.env.oneuptimeSecret" . }}
{{- end }}

{{- define "oneuptime.env.pod" }}
- name: NODE_NAME
  valueFrom:
    fieldRef:
      fieldPath: spec.nodeName
- name: POD_NAME
  valueFrom:
    fieldRef:
      fieldPath: metadata.name
- name: POD_NAMESPACE
  valueFrom:
    fieldRef:
      fieldPath: metadata.namespace
- name: POD_IP
  valueFrom:
    fieldRef:
      fieldPath: status.podIP
{{- end }}

{{/*
Kubernetes identity for OneUptime's own telemetry. Without it the OpenTelemetry
SDK only reports host.name — the pod hostname — so every pod that ever ran is
catalogued as a separate "host". Usage:
  include "oneuptime.env.telemetryIdentity" (dict "Values" $.Values "DeploymentName" (printf "%s-%s" $.Release.Name "app"))
*/}}
{{- define "oneuptime.env.telemetryIdentity" }}
{{- include "oneuptime.env.pod" . }}
- name: POD_UID
  valueFrom:
    fieldRef:
      fieldPath: metadata.uid
- name: K8S_DEPLOYMENT_NAME
  value: {{ .DeploymentName | quote }}
{{- if .Values.openTelemetryExporter.kubernetesClusterName }}
- name: K8S_CLUSTER_NAME
  value: {{ .Values.openTelemetryExporter.kubernetesClusterName | quote }}
{{- end }}
{{- end }}

{{/*
The pod annotations of a pod that runs OneUptime's code: oneuptime.com/pod-logs:
"false" while it exports its own logs, as Telemetry.init decides it: the
exporter's endpoint set and a header to send - openTelemetryExporter.headers, or
OTEL_EXPORTER_OTLP_HEADERS or OTEL_EXPORTER_OTLP_LOGS_HEADERS (or OneUptime's
own OPENTELEMETRY_EXPORTER_OTLP_HEADERS) in the pod's extraEnv, a Secret's
included (hasOtlpHeadersFor: nothing is exported without one) - the service's
disableTelemetryCollection not true, and openTelemetryExporter.skipAgentPodLogs
not false. The OneUptime Kubernetes agent then leaves the pod's stdout and
stderr alone: the exporter already sends every line OneUptime logs, with its
trace and attributes, at its own severity. Renders nothing otherwise, so a pod
template writes its annotations block only when this is not empty. ExtraEnv is
the pod's merged extraEnv, as a list or as oneuptime.mergeExtraEnv renders it.
Usage:
  include "oneuptime.selfTelemetryPodAnnotations" (dict "Values" $.Values "DisableTelemetry" $.Values.app.disableTelemetryCollection "ExtraEnv" $appExtraEnv)
*/}}
{{- define "oneuptime.selfTelemetryPodAnnotations" -}}
{{- $exporter := .Values.openTelemetryExporter | default dict -}}
{{- $endpoint := trim (toString (default "" $exporter.endpoint)) -}}
{{- $hasHeaders := ne (trim (toString (default "" $exporter.headers))) "" -}}
{{- if trim (toString (default "" ($exporter.existingSecret | default dict).name)) -}}
{{- /* The headers read from openTelemetryExporter.existingSecret (#12865). */ -}}
{{- $hasHeaders = true -}}
{{- end -}}
{{- $extraEnv := .ExtraEnv | default list -}}
{{- if kindIs "string" $extraEnv -}}
{{- $extraEnv = fromYamlArray $extraEnv -}}
{{- end -}}
{{- range $extraEnv -}}
{{- if and (kindIs "map" .) (has (toString .name) (list "OPENTELEMETRY_EXPORTER_OTLP_HEADERS" "OTEL_EXPORTER_OTLP_HEADERS" "OTEL_EXPORTER_OTLP_LOGS_HEADERS")) (or .valueFrom (ne (trim (toString (default "" .value))) "")) -}}
{{- $hasHeaders = true -}}
{{- end -}}
{{- end -}}
{{- if and $endpoint $hasHeaders (ne (toString $exporter.skipAgentPodLogs) "false") (ne (toString .DisableTelemetry) "true") -}}
oneuptime.com/pod-logs: "false"
{{- end -}}
{{- end }}



{{/*
oneuptime.service renders an internal Service for a OneUptime workload (app,
worker, critical-worker, telemetry-writer, ingest, home, probes, global-runner
and test-server). MetalLB annotations belong only on the gateway Service in
templates/nginx.yaml (oneuptime.metalLb.pool, in _metallb.tpl), never here.

The define below intentionally preserves the leading newline before
"apiVersion" (no right-trim on `define`): callers place a comment line right
above `{{- include "oneuptime.service" ... }}`.
*/}}
{{- define "oneuptime.service" }}
apiVersion: v1
kind: Service
metadata:
  labels:
    app: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  name: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
  namespace: {{ $.Release.Namespace }}
spec:
  {{- if $.LoadBalancerIP }}
  loadBalancerIP: {{ $.LoadBalancerIP }}
  {{- end }}
  {{- if $.ExternalIPs }}
  externalIPs:
    {{- range $key, $val := $.ExternalIPs }}
    - {{ $val }}
    {{- end }}
  {{- end }}
  {{- if $.Ports }}
  ports:
    {{- range $key, $val := $.Ports }}
    - port: {{ $val }}
      targetPort: {{ $val }}
      name: {{ $key }}
    {{- end }}
  {{- end }}
  selector:
      app: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
  {{- if $.ServiceType }}
  type: {{ $.ServiceType }}
  {{- else }}
  type: ClusterIP
  {{- end}}
{{- end }}


{{/*
Pod nodeSelector with the Linux-only pin merged in.

Every image this chart deploys — the OneUptime services as well as the
bundled postgres, valkey, clickhouse, pgbouncer, kubectl and vLLM images —
is built for linux only. On mixed-OS clusters (e.g. AKS with Windows node
pools) an unpinned pod spec can be scheduled onto a Windows node, where the
image pull can never succeed and the pod sits in ImagePullBackOff forever.
The kubelet labels every node with kubernetes.io/os (stable since
Kubernetes 1.14), so requiring "linux" is always safe.

Takes the workload's user-configured nodeSelector map (or an empty dict when
the workload has no such knob). User-supplied keys win on conflict.

Usage (the include is nindent-ed under the `nodeSelector:` key):
  nodeSelector:
    {{`{{- include "oneuptime.nodeSelector" .Values.app.nodeSelector | nindent 8 }}`}}
*/}}
{{- define "oneuptime.nodeSelector" -}}
{{- /* mergeOverwrite, not merge: sprig merge won't let a zero value ("")
     in the user map displace the pin, breaking last-writer-wins. The
     dest dict is a fresh literal, so .Values is never mutated. */ -}}
{{- toYaml (mergeOverwrite (dict "kubernetes.io/os" "linux") (. | default dict)) -}}
{{- end }}


{{/*
Pod topology spread constraints for a stateless OneUptime service.

The first of these that is set wins:
  1. the service's own list (.Constraints);
  2. the chart-wide `topologySpreadConstraints`, unless the service passes
     "SkipChartWide" (pgbouncer, whose nodeSelector, affinity and tolerations
     never inherit the chart-wide ones either);
  3. when `deployment.spreadReplicasAcrossNodes` is on, one soft rule that
     spreads the service's replicas across nodes.
Renders nothing when none applies.

A constraint without a labelSelector is scoped to the service's own pods
(app: <release>-<service>). On Kubernetes 1.27 and later it is also counted per
rollout revision (matchLabelKeys: [pod-template-hash]) unless it lists
matchLabelKeys of its own. Counting per revision matters because an upgrade
rolls these pods: counted together with the old pods, the second new pod can
join the first on the node that already pulled the new image while the old
pods leave the other node, and the rollout ends with every replica on one
node. Before 1.27 the key is left out, because clusters older than 1.25 do not
know it and Helm's schema validation rejects the manifest.

The soft rule has no zone constraint on purpose. A pod that declares
topologySpreadConstraints replaces the scheduler's built-in defaults, and the
scheduler then leaves out of the scoring every node that lacks one of the
constraints' topology keys. On clusters whose nodes carry no zone label (bare
metal, kind, k3s) a zone constraint would switch the spreading off entirely.
Multi-zone installs add one through `topologySpreadConstraints`.

Each constraint is deep-copied before the labelSelector is filled in, so one
service's selector never leaks into the chart-wide list the next service reads.

Usage (nindent-ed to the pod spec's indentation):
  {{`{{- include "oneuptime.topologySpreadConstraints" (dict "ServiceName" "app" "Constraints" $.Values.app.topologySpreadConstraints "Release" $.Release "Values" $.Values "Capabilities" $.Capabilities) | nindent 6 }}`}}
*/}}
{{- define "oneuptime.topologySpreadConstraints" -}}
{{- $constraints := .Constraints -}}
{{- if and (not $constraints) (not .SkipChartWide) -}}
{{- $constraints = .Values.topologySpreadConstraints -}}
{{- end -}}
{{- if and (not $constraints) .Values.deployment.spreadReplicasAcrossNodes -}}
{{- $constraints = list (dict "maxSkew" 1 "topologyKey" "kubernetes.io/hostname" "whenUnsatisfiable" "ScheduleAnyway") -}}
{{- end -}}
{{- if $constraints -}}
{{- $rendered := list -}}
{{- range $constraints -}}
{{- $constraint := deepCopy . -}}
{{- if not (hasKey $constraint "labelSelector") -}}
{{- $_ := set $constraint "labelSelector" (dict "matchLabels" (dict "app" (printf "%s-%s" $.Release.Name $.ServiceName))) -}}
{{- if and (not (hasKey $constraint "matchLabelKeys")) (semverCompare ">=1.27-0" $.Capabilities.KubeVersion.Version) -}}
{{- $_ := set $constraint "matchLabelKeys" (list "pod-template-hash") -}}
{{- end -}}
{{- end -}}
{{- $rendered = append $rendered $constraint -}}
{{- end -}}
topologySpreadConstraints:
{{ toYaml $rendered | indent 2 }}
{{- end -}}
{{- end }}


{{- define "oneuptime.deployment" }}
apiVersion: apps/v1
kind: Deployment
metadata:
  name: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
  namespace: {{ $.Release.Namespace }}
  labels:
    app: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
    {{- if $.Values.deployment.includeTimestampLabel }}
    date: "{{ now | unixEpoch }}"
    {{- end }}
spec:
  selector:
    matchLabels:
      app: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
  {{- $hpaActive := and (not $.DisableAutoscaler) (eq (include "oneuptime.autoscalingEnabled" (dict "Values" $.Values "Override" $.AutoscalingOverride)) "true") }}
  {{- if not $hpaActive }}
  {{- if not (kindIs "invalid" $.ReplicaCount) }}
  replicas: {{ $.ReplicaCount }}
  {{- else }}
  replicas: {{ $.Values.deployment.replicaCount }}
  {{- end }}
  {{- end }}
  strategy: {{- toYaml $.Values.deployment.updateStrategy | nindent 4 }}
  template:
    metadata:
      {{- /* ExportsTelemetry: the service runs OneUptime's code, which calls Telemetry.init. */}}
      {{- if $.ExportsTelemetry }}
      {{- with (include "oneuptime.selfTelemetryPodAnnotations" (dict "Values" $.Values "DisableTelemetry" (get ($.Env | default dict) "DISABLE_TELEMETRY") "ExtraEnv" $.ExtraEnv)) }}
      annotations:
        {{- . | nindent 8 }}
      {{- end }}
      {{- end }}
      labels:
        app: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
        {{- if $.Values.deployment.includeTimestampLabel }}
        date: "{{ now | unixEpoch }}"
        {{- end }}
        appname: oneuptime
    spec:
      terminationGracePeriodSeconds: {{ include "oneuptime.terminationGracePeriodSeconds" (dict "ServiceValue" $.TerminationGracePeriodSeconds "Default" ($.Values.deployment.terminationGracePeriodSeconds | default 60)) }}
      enableServiceLinks: false
      {{- if $.Values.imagePullSecrets }}
      imagePullSecrets:
        {{- toYaml $.Values.imagePullSecrets | nindent 8 }}
      {{- end }}
      {{- include "oneuptime.securityContext.pod" (dict "Values" $.Values "Own" $.PodSecurityContext "User" "node" "Indent" 6) }}
      {{- if $.hostAliases }}
      hostAliases:
        {{- toYaml $.hostAliases | nindent 8 }}
      {{- end }}
      {{- with ($.Affinity | default $.Values.affinity) }}
      affinity: {{- toYaml . | nindent 8 }}
      {{- end }}
      {{- include "oneuptime.topologySpreadConstraints" (dict "ServiceName" $.ServiceName "Constraints" $.TopologySpreadConstraints "Release" $.Release "Values" $.Values "Capabilities" $.Capabilities) | nindent 6 }}
      {{- if $.Values.tolerations }}
      tolerations: {{- $.Values.tolerations | toYaml | nindent 8 }}
      {{- end }}
      nodeSelector:
        {{- include "oneuptime.nodeSelector" ($.NodeSelector | default $.Values.nodeSelector) | nindent 8 }}
      {{- if or $.Volumes $.ExtraVolumes }}
      volumes:
      {{- range $key, $val := $.Volumes }}
        - name: {{ $key }}
          emptyDir:
            sizeLimit: {{ $val.SizeLimit }}
      {{- end }}
      {{- with $.ExtraVolumes }}
        {{- toYaml . | nindent 8 }}
      {{- end }}
      {{- end }}
      containers:
        {{- if $.ImageName }}
        - image: {{ include "oneuptime.image" (dict "Values" .Values "ServiceName" $.ServiceName "ImageName" $.ImageName) }}
        {{- else }}
        - image: {{ include "oneuptime.image" (dict "Values" .Values "ServiceName" $.ServiceName) }}
        {{- end}}
          name: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
          {{- include "oneuptime.securityContext.container" (dict "Values" $.Values "Own" $.ContainerSecurityContext "Indent" 10) }}
          imagePullPolicy: {{ $.Values.image.pullPolicy }}
          env:
            {{- include "oneuptime.env.common" . | nindent 12 }}
            {{- include "oneuptime.env.runtime" . | nindent 12 }}
            {{- include "oneuptime.env.gracefulShutdown" (dict "TerminationGracePeriodSeconds" $.TerminationGracePeriodSeconds "DefaultTerminationGracePeriodSeconds" ($.Values.deployment.terminationGracePeriodSeconds | default 60) "ExtraEnv" $.ExtraEnv) | nindent 12 }}
            {{- /* Restarts the pods when a key they read, set in the values, changes (oneuptime.releaseKeys.revisionEnv, #12865). */}}
            {{- with include "oneuptime.releaseKeys.revisionEnv" (dict "Values" $.Values "Keys" (list "oneuptime-secret" "encryption-secret" "global-runner-key")) }}
            {{- . | trim | nindent 12 }}
            {{- end }}
            {{- if $.Env }}
            {{- range $key, $val := $.Env }}
            - name: {{ $key }}
              value: {{ $val | squote }}
            {{- end }}
            {{- end }}
            {{- /* outboundProxy: the pods this renders run OneUptime's code (the test server, #13233). A name ExtraEnv sets wins. */}}
            {{- with include "oneuptime.env.outboundProxy" (dict "Values" $.Values "ExtraEnv" $.ExtraEnv) }}{{ . | trim | nindent 12 }}{{- end }}
            {{- with $.ExtraEnv }}
            {{- toYaml . | nindent 12 }}
            {{- end }}
          {{- if or $.Volumes $.ExtraVolumeMounts }}
          volumeMounts:
            {{- range $key, $val := $.Volumes }}
            - name: {{ $key }}
              mountPath: {{ $val.MountPath }}
            {{- end }}
            {{- with $.ExtraVolumeMounts }}
            {{- toYaml . | nindent 12 }}
            {{- end }}
          {{- end }}
          {{- if $.Ports }}
          ports:
            {{- range $key, $val := $.Ports }}
            - containerPort: {{ $val }}
              protocol: TCP
              name: {{ $key }}
            {{- end }}
          {{- end }}
          {{- if $.Resources }}
          resources:
            {{- toYaml $.Resources | nindent 12 }}
          {{- end }}
      restartPolicy: {{ $.Values.image.restartPolicy }}
{{- end }}



{{/*
oneuptime.autoscalingEnabled returns "true" when autoscaling is effectively
enabled for a service, otherwise an empty string. Pass the global Values plus an
optional per-service Override block (e.g. .Values.nginx.autoscaling). A key
present in Override wins over the global .Values.autoscaling default.
Usage: {{- if eq (include "oneuptime.autoscalingEnabled" (dict "Values" $.Values "Override" $.Values.nginx.autoscaling)) "true" }}
*/}}
{{- define "oneuptime.autoscalingEnabled" -}}
{{- $g := .Values.autoscaling | default dict -}}
{{- $o := .Override | default dict -}}
{{- $enabled := $g.enabled -}}
{{- if not $enabled -}}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}
{{- if $cfg.autoscalingEnabled -}}{{- $enabled = true -}}{{- end -}}
{{- end -}}
{{- end -}}
{{- if hasKey $o "enabled" -}}{{- $enabled = $o.enabled -}}{{- end -}}
{{- if $enabled -}}true{{- end -}}
{{- end -}}

{{/*
The most replicas the HorizontalPodAutoscaler oneuptime.autoscaler renders may
run: the global autoscaling.maxReplicas, the `scale:` profile's while the
global is still the stock 100, and the service's own Override above both.
One definition, so the HPA and the capacity budgets
(oneuptime.capacityBudgetWarnings) can never disagree about it.
*/}}
{{- define "oneuptime.autoscaler.maxReplicas" -}}
{{- $g := .Values.autoscaling | default dict -}}
{{- $o := .Override | default dict -}}
{{- $maxReplicas := $g.maxReplicas -}}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- if $scale -}}
{{- $scaleCfg := include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}
{{- if and (eq (int $g.maxReplicas) 100) (($scaleCfg.autoscaling).maxReplicas) -}}{{- $maxReplicas = $scaleCfg.autoscaling.maxReplicas -}}{{- end -}}
{{- end -}}
{{- if hasKey $o "maxReplicas" -}}{{- $maxReplicas = $o.maxReplicas -}}{{- end -}}
{{- int $maxReplicas -}}
{{- end -}}

{{/*
oneuptime.autoscaler renders a HorizontalPodAutoscaler. Each field falls back to
the global .Values.autoscaling block (or active `scale:` profile defaults), but
a per-service Override block (passed as .Override, e.g. .Values.nginx.autoscaling)
can override any subset of enabled / minReplicas / maxReplicas /
targetCPUUtilizationPercentage / targetMemoryUtilizationPercentage. Keys absent
from Override inherit the global/scale defaults.

The block below intentionally preserves the newline immediately before
"apiVersion" (the last override `{{- end }}` is NOT right-trimmed). Callers place
a descriptive "# ... autoscaler" comment right before this include; without the
leading newline Helm's whitespace trimming glues apiVersion onto that comment
line, silently commenting it out and producing "error validating data: apiVersion
not set" on upgrade. Mirrors the leading newline that oneuptime.service relies on.
*/}}
{{- define "oneuptime.autoscaler" }}
{{- $g := .Values.autoscaling | default dict -}}
{{- $o := .Override | default dict -}}
{{- $enabled := eq (include "oneuptime.autoscalingEnabled" (dict "Values" .Values "Override" $o)) "true" -}}
{{- if and $enabled (not .DisableAutoscaler) }}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- $scaleCfg := dict -}}
{{- if $scale -}}{{- $scaleCfg = include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}{{- end -}}
{{- $minReplicas := $g.minReplicas -}}
{{- if and $scale (eq (int $g.minReplicas) 1) (($scaleCfg.autoscaling).minReplicas) -}}{{- $minReplicas = $scaleCfg.autoscaling.minReplicas -}}{{- end -}}
{{- if hasKey $o "minReplicas" -}}{{- $minReplicas = $o.minReplicas -}}{{- end -}}
{{- $maxReplicas := include "oneuptime.autoscaler.maxReplicas" (dict "Values" .Values "Override" $o) -}}
{{- $targets := include "oneuptime.autoscalerTargets" (dict "Values" .Values "Override" $o) | fromYaml -}}
{{- $targetCPU := $targets.cpu -}}
{{- $targetMemory := $targets.memory -}}
{{- $globalBehavior := ($g.behavior) | default dict -}}
{{- $tierBehavior := ($o.behavior) | default dict -}}
{{- $gUp := $globalBehavior.scaleUp | default dict -}}
{{- $tUp := $tierBehavior.scaleUp | default dict -}}
{{- $upStabilization := 30 -}}
{{- if not (kindIs "invalid" $gUp.stabilizationWindowSeconds) -}}{{- $upStabilization = int $gUp.stabilizationWindowSeconds -}}{{- end -}}
{{- if not (kindIs "invalid" $tUp.stabilizationWindowSeconds) -}}{{- $upStabilization = int $tUp.stabilizationWindowSeconds -}}{{- end -}}
{{- $upSelectPolicy := $tUp.selectPolicy | default $gUp.selectPolicy | default "Max" -}}
{{- $upPolicies := list (dict "type" "Percent" "value" 100 "periodSeconds" 60) (dict "type" "Pods" "value" 4 "periodSeconds" 60) -}}
{{- if $gUp.policies -}}{{- $upPolicies = $gUp.policies -}}{{- end -}}
{{- if $tUp.policies -}}{{- $upPolicies = $tUp.policies -}}{{- end -}}
{{- $gDown := $globalBehavior.scaleDown | default dict -}}
{{- $tDown := $tierBehavior.scaleDown | default dict -}}
{{- $downStabilization := 300 -}}
{{- if not (kindIs "invalid" $gDown.stabilizationWindowSeconds) -}}{{- $downStabilization = int $gDown.stabilizationWindowSeconds -}}{{- end -}}
{{- if not (kindIs "invalid" $tDown.stabilizationWindowSeconds) -}}{{- $downStabilization = int $tDown.stabilizationWindowSeconds -}}{{- end -}}
{{- $downSelectPolicy := $tDown.selectPolicy | default $gDown.selectPolicy | default "Max" -}}
{{- $downPolicies := list (dict "type" "Percent" "value" 25 "periodSeconds" 60) -}}
{{- if $gDown.policies -}}{{- $downPolicies = $gDown.policies -}}{{- end -}}
{{- if $tDown.policies -}}{{- $downPolicies = $tDown.policies -}}{{- end -}}
{{- $upPolicyList := list -}}
{{- range $upPolicies -}}
  {{- $upPolicyList = append $upPolicyList (dict "type" .type "value" (int .value) "periodSeconds" (int .periodSeconds)) -}}
{{- end -}}
{{- $downPolicyList := list -}}
{{- range $downPolicies -}}
  {{- $downPolicyList = append $downPolicyList (dict "type" .type "value" (int .value) "periodSeconds" (int .periodSeconds)) -}}
{{- end }}
apiVersion: autoscaling/v2
kind: HorizontalPodAutoscaler
metadata:
  name: {{ printf "%s-%s" $.Release.Name $.ServiceName  }}
  namespace: {{ $.Release.Namespace }}
  labels:
    appname: oneuptime
spec:
  scaleTargetRef:
    apiVersion: apps/v1
    kind: Deployment
    name: {{ printf "%s-%s" $.Release.Name $.ServiceName }}
  minReplicas: {{ $minReplicas }}
  maxReplicas: {{ $maxReplicas }}
  metrics:
    {{- if $targetCPU }}
    - type: Resource
      resource:
        name: cpu
        target:
          type: Utilization
          averageUtilization: {{ $targetCPU }}
    {{- end }}
    {{- if $targetMemory }}
    - type: Resource
      resource:
        name: memory
        target:
          type: Utilization
          averageUtilization: {{ $targetMemory }}
    {{- end }}
  behavior:
    scaleUp:
      stabilizationWindowSeconds: {{ $upStabilization }}
      policies:
        {{- toYaml $upPolicyList | nindent 8 }}
      selectPolicy: {{ $upSelectPolicy }}
    scaleDown:
      stabilizationWindowSeconds: {{ $downStabilization }}
      policies:
        {{- toYaml $downPolicyList | nindent 8 }}
      selectPolicy: {{ $downSelectPolicy }}
{{- end }}
{{- end }}

{{/*
oneuptime.autoscalerTargets returns, as YAML, the utilization targets of the
HorizontalPodAutoscaler oneuptime.autoscaler renders: `cpu` and `memory`, each
a percentage, present only when set and not 0. Each falls back from the
per-service Override to the global .Values.autoscaling block.

Usage: include "oneuptime.autoscalerTargets" (dict "Values" $.Values "Override" $.Values.nginx.autoscaling) | fromYaml
*/}}
{{- define "oneuptime.autoscalerTargets" -}}
{{- $g := .Values.autoscaling | default dict -}}
{{- $o := .Override | default dict -}}
{{- $targetCPU := $g.targetCPUUtilizationPercentage -}}
{{- if hasKey $o "targetCPUUtilizationPercentage" -}}{{- $targetCPU = $o.targetCPUUtilizationPercentage -}}{{- end -}}
{{- $targetMemory := $g.targetMemoryUtilizationPercentage -}}
{{- if hasKey $o "targetMemoryUtilizationPercentage" -}}{{- $targetMemory = $o.targetMemoryUtilizationPercentage -}}{{- end -}}
{{- if $targetCPU }}
cpu: {{ $targetCPU }}
{{- end }}
{{- if $targetMemory }}
memory: {{ $targetMemory }}
{{- end }}
{{- end -}}

{{/*
oneuptime.autoscalerUnmeasurable returns, comma-separated, the resources
("cpu", "memory") the HorizontalPodAutoscaler from oneuptime.autoscaler
targets for one service while its pods request none of them. An HPA measures
utilization against the pods' requests: it cannot use a target its pods do
not request, and then never scales the service down (nor at all, when it can
use no target). A limit counts, because Kubernetes copies a container's limit
to its unset request. Empty when the service gets no HPA, or when every
target can be measured.

The chart cannot see requests a cluster adds by itself (a LimitRange, GKE
Autopilot), so NOTES.txt only warns about these instead of leaving the HPA
out, which would end autoscaling that works on such clusters.

Pass the same Values, Override and DisableAutoscaler as the service's
oneuptime.autoscaler include, and the effective resources of the pod's only
container as Resources.
*/}}
{{- define "oneuptime.autoscalerUnmeasurable" -}}
{{- $o := .Override | default dict -}}
{{- if and (eq (include "oneuptime.autoscalingEnabled" (dict "Values" .Values "Override" $o)) "true") (not .DisableAutoscaler) -}}
{{- $targets := include "oneuptime.autoscalerTargets" (dict "Values" .Values "Override" $o) | fromYaml -}}
{{- /* An HPA without metrics gets the API server's default: 80% CPU. */ -}}
{{- if not $targets -}}{{- $targets = dict "cpu" 80 -}}{{- end -}}
{{- $resources := .Resources | default dict -}}
{{- $requests := $resources.requests | default dict -}}
{{- $limits := $resources.limits | default dict -}}
{{- $missing := list -}}
{{- range $resource := list "cpu" "memory" -}}
{{- if and (hasKey $targets $resource) (not (get $requests $resource)) (not (get $limits $resource)) -}}
{{- $missing = append $missing $resource -}}
{{- end -}}
{{- end -}}
{{- join ", " $missing -}}
{{- end -}}
{{- end -}}

{{/*
oneuptime.unlimitedNodeServiceWarnings returns one line per Node.js service
that renders without a memory limit, for NOTES.txt (#12133). Each image sizes
its Node.js heap to three quarters of its memory limit, and to 8096 MB
without one, whatever the node has; such a pod also has no ceiling before
the node itself runs short. With no `scale:` profile, oneuptime.stockResources
gives each a limit, so this lists only services whose resources were set
without one. Home is left out: the marketing site ships with requests and no
limit (home.resources). Each service's conditions mirror its template's, and
its resources what its container gets. tests/stock-resources_test.yaml
checks it.
*/}}
{{- define "oneuptime.unlimitedNodeServiceWarnings" -}}
{{- $V := .Values -}}
{{- $services := list -}}
{{- if not $V.deployment.disableDeployments -}}
{{- if $V.nginx.enabled -}}
{{- $services = append $services (dict "Key" "nginx" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "nginx" "Configured" $V.nginx.resources) | fromYaml)) -}}
{{- end -}}
{{- if $V.app.enabled -}}
{{- $services = append $services (dict "Key" "app" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "app" "Configured" $V.app.resources) | fromYaml)) -}}
{{- end -}}
{{- if eq (include "oneuptime.worker.enabled" (dict "Values" $V)) "true" -}}
{{- $services = append $services (dict "Key" "worker" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "worker" "Configured" $V.worker.resources) | fromYaml)) -}}
{{- end -}}
{{- if eq (include "oneuptime.criticalWorker.enabled" (dict "Values" $V)) "true" -}}
{{- $services = append $services (dict "Key" "criticalWorker" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "criticalWorker" "Configured" $V.criticalWorker.resources) | fromYaml)) -}}
{{- end -}}
{{- if eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" $V)) "true" -}}
{{- $services = append $services (dict "Key" "telemetryWriter" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "telemetryWriter" "Configured" $V.telemetryWriter.resources) | fromYaml)) -}}
{{- end -}}
{{- if eq (include "oneuptime.ingest.enabled" (dict "Values" $V)) "true" -}}
{{- $services = append $services (dict "Key" "ingest" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "ingest" "Configured" $V.ingest.resources) | fromYaml)) -}}
{{- end -}}
{{- if $V.globalRunner.enabled -}}
{{- $services = append $services (dict "Key" "globalRunner" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "globalRunner" "Configured" $V.globalRunner.resources) | fromYaml)) -}}
{{- end -}}
{{- if $V.migrate.enabled -}}
{{- $services = append $services (dict "Key" "migrate" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "migrate" "Configured" $V.migrate.resources) | fromYaml)) -}}
{{- end -}}
{{- range $key, $val := $V.probes -}}
{{- if or (not (hasKey $val "enabled")) $val.enabled -}}
{{- $services = append $services (dict "Key" (printf "probes.%s" $key) "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "probe" "Configured" $val.resources) | fromYaml)) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $lines := list -}}
{{- range $services -}}
{{- if not ((.Resources).limits).memory -}}
{{- $lines = append $lines (printf "  - %s: set %s.resources.limits.memory" .Key .Key) -}}
{{- end -}}
{{- end -}}
{{- join "\n" $lines -}}
{{- end -}}

{{/*
oneuptime.autoscalerRequestWarnings returns one line per service whose
HorizontalPodAutoscaler cannot measure its pods
(oneuptime.autoscalerUnmeasurable), naming the requests to set, for
NOTES.txt. Each service's conditions mirror where its template includes
oneuptime.autoscaler, and its resources what its Deployment's container gets;
tests/hpa-request-warning_test.yaml checks the two agree.
*/}}
{{- define "oneuptime.autoscalerRequestWarnings" -}}
{{- $V := .Values -}}
{{- $services := list -}}
{{- if not $V.deployment.disableDeployments -}}
{{- /* templates/nginx.yaml */ -}}
{{- if and $V.nginx.enabled (not $V.nginx.disableAutoscaler) -}}
{{- $services = append $services (dict "Key" "nginx" "Override" $V.nginx.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "nginx" "Configured" $V.nginx.resources) | fromYaml)) -}}
{{- end -}}
{{- /* templates/app.yaml: KEDA replaces the HPA when it scales the app */ -}}
{{- if and $V.app.enabled (not $V.app.disableAutoscaler) (not (and $V.keda.enabled (($V.app.keda).enabled))) -}}
{{- $services = append $services (dict "Key" "app" "Override" $V.app.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "app" "Configured" $V.app.resources) | fromYaml)) -}}
{{- end -}}
{{- /* templates/home.yaml, with its stock resources */ -}}
{{- if and $V.home.enabled (not $V.home.disableAutoscaler) -}}
{{- $homeStockResources := dict "requests" (dict "cpu" "300m" "memory" "512Mi") -}}
{{- $services = append $services (dict "Key" "home" "Override" $V.home.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "home" "Configured" $V.home.resources "StockDefault" $homeStockResources) | fromYaml)) -}}
{{- end -}}
{{- /* templates/worker.yaml: KEDA replaces the HPA when it scales the worker */ -}}
{{- if and (eq (include "oneuptime.worker.enabled" (dict "Values" $V)) "true") (not $V.worker.disableAutoscaler) (not (and $V.keda.enabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "worker")))) -}}
{{- $services = append $services (dict "Key" "worker" "Override" $V.worker.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "worker" "Configured" $V.worker.resources) | fromYaml)) -}}
{{- end -}}
{{- /* templates/critical-worker.yaml: KEDA replaces the HPA when it scales the critical workers */ -}}
{{- if and (eq (include "oneuptime.criticalWorker.enabled" (dict "Values" $V)) "true") (not $V.criticalWorker.disableAutoscaler) (not (and $V.keda.enabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "criticalWorker")))) -}}
{{- $services = append $services (dict "Key" "criticalWorker" "Override" $V.criticalWorker.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "criticalWorker" "Configured" $V.criticalWorker.resources) | fromYaml)) -}}
{{- end -}}
{{- /* templates/probe.yaml: one Deployment and HPA per enabled probe */ -}}
{{- range $key, $val := $V.probes -}}
{{- if and (or (not (hasKey $val "enabled")) $val.enabled) (not $val.disableAutoscaler) (not (and $V.keda.enabled (and $val.keda $val.keda.enabled))) -}}
{{- $services = append $services (dict "Key" (printf "probes.%s" $key) "Override" $val.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "probe" "Configured" $val.resources) | fromYaml)) -}}
{{- end -}}
{{- end -}}
{{- /* templates/ingest.yaml: KEDA replaces the HPA when it scales ingest */ -}}
{{- if and (eq (include "oneuptime.ingest.enabled" (dict "Values" $V)) "true") (not $V.ingest.disableAutoscaler) (not (and $V.keda.enabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "ingest")))) -}}
{{- $services = append $services (dict "Key" "ingest" "Override" $V.ingest.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "ingest" "Configured" $V.ingest.resources) | fromYaml)) -}}
{{- end -}}
{{- /* templates/telemetry-writer.yaml: explicit opt-in only, and KEDA replaces the HPA */ -}}
{{- if and (eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" $V)) "true") (($V.telemetryWriter.autoscaling | default dict).enabled) (not (and $V.keda.enabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "telemetryWriter")))) -}}
{{- $services = append $services (dict "Key" "telemetryWriter" "Override" $V.telemetryWriter.autoscaling "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "telemetryWriter" "Configured" $V.telemetryWriter.resources) | fromYaml)) -}}
{{- end -}}
{{- /* templates/test-server.yaml: its Deployment takes testServer.resources as they are */ -}}
{{- if $V.testServer.enabled -}}
{{- $services = append $services (dict "Key" "testServer" "Override" $V.testServer.autoscaling "DisableAutoscaler" $V.testServer.disableAutoscaler "Resources" $V.testServer.resources) -}}
{{- end -}}
{{- end -}}
{{- $lines := list -}}
{{- range $services -}}
{{- $missing := include "oneuptime.autoscalerUnmeasurable" (dict "Values" $V "Override" .Override "DisableAutoscaler" .DisableAutoscaler "Resources" .Resources) -}}
{{- if $missing -}}
{{- $key := .Key -}}
{{- $requests := list -}}
{{- range splitList ", " $missing -}}
{{- $requests = append $requests (printf "%s.resources.requests.%s" $key .) -}}
{{- end -}}
{{- $lines = append $lines (printf "  - %s: set %s" $key (join " and " $requests)) -}}
{{- end -}}
{{- end -}}
{{- join "\n" $lines -}}
{{- end -}}


{{/*
oneuptime.singleProcessCpuWarnings returns one line per Node.js service whose
CPU utilization target is above what one Node.js process can reach, for
NOTES.txt. Every pod of these services runs one Node.js process (app, worker,
ingest and telemetryWriter are the App image with different roles; probes and
home each run `node Index.js`), and one process uses at most one CPU, however
many the pod requests. Utilization is measured against the request, so the
most a pod can show is 100 / requests.cpu (in cores) percent, and a higher
target is never reached: the service never scales up and its pods saturate
until the liveness probe restarts them. Services that are not one Node.js
process (nginx, the global Runner, the databases) are left out.

Warns when target * request (in millicores) > 100000, and never fails: an
install with such a target keeps upgrading. A service with no CPU request is
left to oneuptime.autoscalerRequestWarnings (and, for KEDA, to the render
failure that already asks for it). Each service's conditions mirror the
template that renders its KEDA ScaledObject (templates/keda-scaledobjects.yaml)
or, otherwise, its HPA (oneuptime.autoscalerRequestWarnings lists those);
KEDA replaces the HPA, as there. The probes' ScaledObjects have no CPU
trigger, so only their HPA is covered.
tests/single-process-cpu-target-warning_test.yaml checks them.
*/}}
{{- define "oneuptime.singleProcessCpuWarnings" -}}
{{- $V := .Values -}}
{{- $services := list -}}
{{- if not $V.deployment.disableDeployments -}}
{{- $workerEnabled := eq (include "oneuptime.worker.enabled" (dict "Values" $V)) "true" -}}
{{- $twEnabled := eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" $V)) "true" -}}
{{- $ingestEnabled := eq (include "oneuptime.ingest.enabled" (dict "Values" $V)) "true" -}}
{{- /* KEDA: the ScaledObject's own CPU target, with its service's resources. */ -}}
{{- $kedaApp := and $V.keda.enabled $V.app.enabled (($V.app.keda).enabled) (not $V.app.disableAutoscaler) -}}
{{- $kedaWorker := and $V.keda.enabled $workerEnabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "worker")) (not $V.worker.disableAutoscaler) -}}
{{- $criticalWorkerEnabled := eq (include "oneuptime.criticalWorker.enabled" (dict "Values" $V)) "true" -}}
{{- $kedaCriticalWorker := and $V.keda.enabled $criticalWorkerEnabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "criticalWorker")) (not $V.criticalWorker.disableAutoscaler) -}}
{{- $kedaTw := and $V.keda.enabled $twEnabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "telemetryWriter")) -}}
{{- $kedaIngest := and $V.keda.enabled $ingestEnabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" "ingest")) (not $V.ingest.disableAutoscaler) -}}
{{- if $kedaApp -}}
{{- $services = append $services (dict "Key" "app" "Path" "app.keda.targetCPUUtilizationPercentage" "Target" $V.app.keda.targetCPUUtilizationPercentage "Scaler" "KEDA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "app" "Configured" $V.app.resources) | fromYaml)) -}}
{{- else if and $V.app.enabled (not $V.app.disableAutoscaler) -}}
{{- $services = append $services (dict "Key" "app" "Override" $V.app.autoscaling "Scaler" "HPA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "app" "Configured" $V.app.resources) | fromYaml)) -}}
{{- end -}}
{{- if $kedaWorker -}}
{{- $services = append $services (dict "Key" "worker" "Path" "worker.keda.targetCPUUtilizationPercentage" "Target" $V.worker.keda.targetCPUUtilizationPercentage "Scaler" "KEDA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "worker" "Configured" $V.worker.resources) | fromYaml)) -}}
{{- else if and $workerEnabled (not $V.worker.disableAutoscaler) -}}
{{- $services = append $services (dict "Key" "worker" "Override" $V.worker.autoscaling "Scaler" "HPA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "worker" "Configured" $V.worker.resources) | fromYaml)) -}}
{{- end -}}
{{- if $kedaCriticalWorker -}}
{{- $services = append $services (dict "Key" "criticalWorker" "Path" "criticalWorker.keda.targetCPUUtilizationPercentage" "Target" $V.criticalWorker.keda.targetCPUUtilizationPercentage "Scaler" "KEDA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "criticalWorker" "Configured" $V.criticalWorker.resources) | fromYaml)) -}}
{{- else if and $criticalWorkerEnabled (not $V.criticalWorker.disableAutoscaler) -}}
{{- $services = append $services (dict "Key" "criticalWorker" "Override" $V.criticalWorker.autoscaling "Scaler" "HPA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "criticalWorker" "Configured" $V.criticalWorker.resources) | fromYaml)) -}}
{{- end -}}
{{- if $kedaIngest -}}
{{- $services = append $services (dict "Key" "ingest" "Path" "ingest.keda.targetCPUUtilizationPercentage" "Target" $V.ingest.keda.targetCPUUtilizationPercentage "Scaler" "KEDA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "ingest" "Configured" $V.ingest.resources) | fromYaml)) -}}
{{- else if and $ingestEnabled (not $V.ingest.disableAutoscaler) -}}
{{- $services = append $services (dict "Key" "ingest" "Override" $V.ingest.autoscaling "Scaler" "HPA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "ingest" "Configured" $V.ingest.resources) | fromYaml)) -}}
{{- end -}}
{{- if $kedaTw -}}
{{- $services = append $services (dict "Key" "telemetryWriter" "Path" "telemetryWriter.keda.targetCPUUtilizationPercentage" "Target" $V.telemetryWriter.keda.targetCPUUtilizationPercentage "Scaler" "KEDA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "telemetryWriter" "Configured" $V.telemetryWriter.resources) | fromYaml)) -}}
{{- else if and $twEnabled (($V.telemetryWriter.autoscaling | default dict).enabled) -}}
{{- $services = append $services (dict "Key" "telemetryWriter" "Override" $V.telemetryWriter.autoscaling "Scaler" "HPA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "telemetryWriter" "Configured" $V.telemetryWriter.resources) | fromYaml)) -}}
{{- end -}}
{{- if and $V.home.enabled (not $V.home.disableAutoscaler) -}}
{{- $homeStockResources := dict "requests" (dict "cpu" "300m" "memory" "512Mi") -}}
{{- $services = append $services (dict "Key" "home" "Override" $V.home.autoscaling "Scaler" "HPA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "home" "Configured" $V.home.resources "StockDefault" $homeStockResources) | fromYaml)) -}}
{{- end -}}
{{- range $key, $val := $V.probes -}}
{{- if and (or (not (hasKey $val "enabled")) $val.enabled) (not $val.disableAutoscaler) (not (and $V.keda.enabled (and $val.keda $val.keda.enabled))) -}}
{{- $services = append $services (dict "Key" (printf "probes.%s" $key) "Override" $val.autoscaling "Scaler" "HPA" "Resources" (include "oneuptime.effectiveResources" (dict "Values" $V "Service" "probe" "Configured" $val.resources) | fromYaml)) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $lines := list -}}
{{- range $services -}}
{{- $path := .Path -}}
{{- $target := .Target -}}
{{- if eq .Scaler "HPA" -}}
{{- $override := .Override | default dict -}}
{{- if eq (include "oneuptime.autoscalingEnabled" (dict "Values" $V "Override" $override)) "true" -}}
{{- $targets := include "oneuptime.autoscalerTargets" (dict "Values" $V "Override" $override) | fromYaml -}}
{{- $target = $targets.cpu -}}
{{- $path = "autoscaling.targetCPUUtilizationPercentage" -}}
{{- if hasKey $override "targetCPUUtilizationPercentage" -}}{{- $path = printf "%s.autoscaling.targetCPUUtilizationPercentage" .Key -}}{{- end -}}
{{- else -}}
{{- $target = 0 -}}
{{- end -}}
{{- end -}}
{{- $request := (.Resources | default dict).requests | default dict -}}
{{- $cpu := get $request "cpu" -}}
{{- $targetPercent := int ($target | default 0) -}}
{{- if and $cpu (gt $targetPercent 0) -}}
{{- $millicores := include "oneuptime.cpuToMillicores" $cpu | int64 -}}
{{- if and (gt $millicores 0) (gt (mul $targetPercent $millicores) 100000) -}}
{{- $ceiling := div 100000 $millicores -}}
{{- $fitMillicores := div 100000 $targetPercent -}}
{{- $fit := printf "%dm" $fitMillicores -}}
{{- if ge $fitMillicores 1000 -}}{{- $fit = printf "%d" (div $fitMillicores 1000) -}}{{- end -}}
{{- $scaler := "KEDA" -}}{{- if eq .Scaler "HPA" -}}{{- $scaler = "the HPA" -}}{{- end -}}
{{- $unit := "CPU" -}}{{- if ge $fitMillicores 2000 -}}{{- $unit = "CPUs" -}}{{- end -}}{{- if lt $fitMillicores 1000 -}}{{- $unit = "" -}}{{- end -}}
{{- $lines = append $lines (printf "  - %s is %d with %s.resources.requests.cpu %s: one Node.js process per pod tops out near %d%%, so %s may never scale it. Use a target of %d or lower, or request %s%s." $path $targetPercent .Key (toString $cpu) $ceiling $scaler $ceiling $fit (ternary (printf " %s" $unit) "" (ne $unit ""))) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- join "\n" $lines -}}
{{- end -}}

{{/*
The most pods one Postgres-using service can run at once: its KEDA maxReplicas
when KEDA scales it, its HPA's maxReplicas (or its replicas, if more) when an
HPA does, and its replicas otherwise - the same decisions its own template
makes. OwnHpaOnly is the telemetry writer's rule: only its own
autoscaling.enabled gives it an HPA, never the global one.
*/}}
{{- define "oneuptime.capacity.maxPods" -}}
{{- $V := .Values -}}
{{- $svc := .ServiceValues | default dict -}}
{{- $replicas := int (include "oneuptime.effectiveReplicaCount" (dict "Values" $V "Service" .Key "Configured" $svc.replicaCount "StockDefault" (.StockDefault | default 1) "Fallback" .Fallback)) -}}
{{- if and .KedaCapable $V.keda.enabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" .Key)) (not $svc.disableAutoscaler) -}}
{{- int (($svc.keda).maxReplicas | default 100) -}}
{{- else if $svc.disableAutoscaler -}}
{{- $replicas -}}
{{- else -}}
{{- $hpa := false -}}
{{- if .OwnHpaOnly -}}
{{- $hpa = (($svc.autoscaling | default dict).enabled) -}}
{{- else -}}
{{- $hpa = eq (include "oneuptime.autoscalingEnabled" (dict "Values" $V "Override" $svc.autoscaling)) "true" -}}
{{- end -}}
{{- if $hpa -}}
{{- max (int (include "oneuptime.autoscaler.maxReplicas" (dict "Values" $V "Override" $svc.autoscaling))) $replicas -}}
{{- else -}}
{{- $replicas -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The fewest pods one service runs: its KEDA minReplicas when KEDA scales it,
its HPA's minReplicas when an HPA does, and its replicas otherwise - the
counterpart of oneuptime.capacity.maxPods, with the same decisions.
*/}}
{{- define "oneuptime.capacity.minPods" -}}
{{- $V := .Values -}}
{{- $svc := .ServiceValues | default dict -}}
{{- $replicas := int (include "oneuptime.effectiveReplicaCount" (dict "Values" $V "Service" .Key "Configured" $svc.replicaCount "StockDefault" (.StockDefault | default 1) "Fallback" .Fallback)) -}}
{{- if and .KedaCapable $V.keda.enabled (include "oneuptime.keda.tierEnabled" (dict "Values" $V "Tier" .Key)) (not $svc.disableAutoscaler) -}}
{{- int (($svc.keda).minReplicas | default 1) -}}
{{- else if $svc.disableAutoscaler -}}
{{- $replicas -}}
{{- else -}}
{{- $hpa := false -}}
{{- if .OwnHpaOnly -}}
{{- $hpa = (($svc.autoscaling | default dict).enabled) -}}
{{- else -}}
{{- $hpa = eq (include "oneuptime.autoscalingEnabled" (dict "Values" $V "Override" $svc.autoscaling)) "true" -}}
{{- end -}}
{{- if $hpa -}}
{{- $g := $V.autoscaling | default dict -}}
{{- $o := $svc.autoscaling | default dict -}}
{{- $min := int ($g.minReplicas | default 1) -}}
{{- $scale := include "oneuptime.scale" (dict "Values" $V) -}}
{{- if $scale -}}
{{- $scaleCfg := include "oneuptime.scale.config" (dict "Values" $V) | fromYaml -}}
{{- if and (eq $min 1) (($scaleCfg.autoscaling).minReplicas) -}}{{- $min = int $scaleCfg.autoscaling.minReplicas -}}{{- end -}}
{{- end -}}
{{- if hasKey $o "minReplicas" -}}{{- $min = int $o.minReplicas -}}{{- end -}}
{{- $min -}}
{{- else -}}
{{- $replicas -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
THE SIZING REPORT (sizing.report: true), printed after install or upgrade, or
with `helm install --dry-run`: what this configuration runs, from the same
numbers the templates use - pods per service at the least and at full
scale-out, what each pod requests, the totals a cluster must have room for,
and the databases' pods and volumes. They are what the configuration is set
up for, not measured throughput. docs/sizing.md.
*/}}
{{- define "oneuptime.sizingReport" -}}
{{- $V := .Values -}}
{{- $lines := list -}}
{{- $workerEnabled := eq (include "oneuptime.worker.enabled" (dict "Values" $V)) "true" -}}
{{- $twEnabled := eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" $V)) "true" -}}
{{- $ingestEnabled := eq (include "oneuptime.ingest.enabled" (dict "Values" $V)) "true" -}}
{{- $services := list -}}
{{- if not $V.deployment.disableDeployments -}}
{{- if ($V.nginx).enabled -}}{{- $services = append $services (dict "Key" "nginx" "Svc" $V.nginx "Keda" false "StockDefault" 1) -}}{{- end -}}
{{- if $V.app.enabled -}}{{- $services = append $services (dict "Key" "app" "Svc" $V.app "Keda" true "StockDefault" 1) -}}{{- end -}}
{{- if $workerEnabled -}}{{- $services = append $services (dict "Key" "worker" "Svc" $V.worker "Keda" true "StockDefault" 1) -}}{{- end -}}
{{- if eq (include "oneuptime.criticalWorker.enabled" (dict "Values" $V)) "true" -}}{{- $services = append $services (dict "Key" "criticalWorker" "Svc" $V.criticalWorker "Keda" true "StockDefault" 2) -}}{{- end -}}
{{- if $ingestEnabled -}}{{- $services = append $services (dict "Key" "ingest" "Svc" $V.ingest "Keda" true "StockDefault" 2) -}}{{- end -}}
{{- if $twEnabled -}}{{- $services = append $services (dict "Key" "telemetryWriter" "Svc" $V.telemetryWriter "Keda" true "OwnHpaOnly" true "StockDefault" 2) -}}{{- end -}}
{{- end -}}
{{- $lines = append $lines (printf "  %-16s %-11s %-12s %-15s %s" "Service" "Pods" "CPU request" "Memory request" "Memory limit") -}}
{{- $minPodsTotal := 0 -}}{{- $maxPodsTotal := 0 -}}
{{- $minCpu := 0 -}}{{- $maxCpu := 0 -}}
{{- $minMem := 0 -}}{{- $maxMem := 0 -}}
{{- range $services -}}
{{- $args := dict "Values" $V "Key" .Key "ServiceValues" .Svc "KedaCapable" .Keda "OwnHpaOnly" .OwnHpaOnly "StockDefault" .StockDefault "Fallback" $V.deployment.replicaCount -}}
{{- $min := int (include "oneuptime.capacity.minPods" $args) -}}
{{- $max := int (include "oneuptime.capacity.maxPods" $args) -}}
{{- $res := include "oneuptime.effectiveResources" (dict "Values" $V "Service" .Key "Configured" .Svc.resources) | fromYaml -}}
{{- $cpuReq := toString ((($res).requests).cpu | default "") -}}
{{- $memReq := toString ((($res).requests).memory | default "") -}}
{{- $memLim := toString ((($res).limits).memory | default "") -}}
{{- $cpuM := 0 -}}{{- if $cpuReq -}}{{- $cpuM = int (include "oneuptime.cpuToMillicores" $cpuReq) -}}{{- end -}}
{{- $memB := 0 -}}{{- if $memReq -}}{{- $memB = int64 (include "oneuptime.memoryToBytes" $memReq) -}}{{- end -}}
{{- $minPodsTotal = add $minPodsTotal $min -}}{{- $maxPodsTotal = add $maxPodsTotal $max -}}
{{- $minCpu = add $minCpu (mul $min $cpuM) -}}{{- $maxCpu = add $maxCpu (mul $max $cpuM) -}}
{{- $minMem = add $minMem (mul $min $memB) -}}{{- $maxMem = add $maxMem (mul $max $memB) -}}
{{- $pods := ternary (printf "%d" $min) (printf "%d-%d" $min $max) (eq $min $max) -}}
{{- $lines = append $lines (printf "  %-16s %-11s %-12s %-15s %s" .Key $pods ($cpuReq | default "-") ($memReq | default "-") ($memLim | default "-")) -}}
{{- end -}}
{{- $lines = append $lines "" -}}
{{- $lines = append $lines (printf "  These services request, at their least: %d pods, %.1f CPU, %.1f GiB of memory." $minPodsTotal (divf $minCpu 1000.0) (divf $minMem 1073741824.0)) -}}
{{- $lines = append $lines (printf "  At full scale-out:                       %d pods, %.1f CPU, %.1f GiB of memory." $maxPodsTotal (divf $maxCpu 1000.0) (divf $maxMem 1073741824.0)) -}}
{{- $lines = append $lines "" -}}
{{- /* Databases: where the data lives, and how many copies. */ -}}
{{- $cnpg := $V.postgresOperator.cnpg -}}
{{- if include "oneuptime.postgres.onCnpg" . -}}
{{- $lines = append $lines (printf "  Postgres: CloudNativePG, %s instance(s), a %s volume each." (include "oneuptime.cnpg.instances" .) (include "oneuptime.effectivePersistenceSize" (dict "Values" $V "Service" "postgresql" "Configured" (($cnpg.persistence).size | default "25Gi") "StockDefault" "25Gi"))) -}}
{{- else if $V.postgresql.enabled -}}
{{- $state := include "oneuptime.persistence.state" (dict "Root" . "Service" "postgresql") | fromYaml -}}
{{- $lines = append $lines (printf "  Postgres: built in, 1 pod, a %s volume." $state.render) -}}
{{- else -}}
{{- $lines = append $lines "  Postgres: your own (externalPostgres)." -}}
{{- end -}}
{{- $altinity := $V.clickhouseOperator.altinity -}}
{{- if include "oneuptime.clickhouse.onAltinity" . -}}
{{- $shards := int (include "oneuptime.altinity.shards" .) -}}
{{- $replicas := int (include "oneuptime.altinity.replicas" .) -}}
{{- $lines = append $lines (printf "  ClickHouse: Altinity operator, %d shard(s) x %d replica(s) = %d pods, a %s volume each." $shards $replicas (mul $shards $replicas) (include "oneuptime.effectivePersistenceSize" (dict "Values" $V "Service" "clickhouse" "Configured" (($altinity.persistence).size | default "25Gi") "StockDefault" "25Gi"))) -}}
{{- else if $V.clickhouse.enabled -}}
{{- $state := include "oneuptime.persistence.state" (dict "Root" . "Service" "clickhouse") | fromYaml -}}
{{- $lines = append $lines (printf "  ClickHouse: built in, 1 pod, a %s volume." $state.render) -}}
{{- else -}}
{{- $lines = append $lines "  ClickHouse: your own (externalClickhouse)." -}}
{{- end -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- if $valkey.enabled -}}
{{- $lines = append $lines (printf "  Valkey (cache): built in, 1 pod, %s." (ternary "persisted to a volume" "in memory only" (not (not (($valkey.master).persistence).enabled)))) -}}
{{- else -}}
{{- $lines = append $lines "  Valkey (cache): your own (externalValkey)." -}}
{{- end -}}
{{- $queueValkey := include "oneuptime.valkeyQueue" . | fromYaml -}}
{{- if $queueValkey.enabled -}}
{{- $lines = append $lines "  Valkey (queues): built in, 1 pod, persisted to a volume (valkey.queue)." -}}
{{- else if (($V.externalValkey).queue).host -}}
{{- $lines = append $lines "  Valkey (queues): your own (externalValkey.queue)." -}}
{{- else -}}
{{- $lines = append $lines "  Valkey (queues): shares the cache Valkey - see valkey.queue." -}}
{{- end -}}
{{- join "\n" $lines -}}
{{- end -}}

{{/*
CAPACITY BUDGETS THE CHART CAN CHECK BY ITSELF.

docs/production-checklist.md asked people to do two sums by hand, with numbers
this chart already has:

  - Postgres connections. Every pod of app, worker, ingest, the telemetry
    writer and nginx opens up to its pool (databaseMaxOpenConnections; the
    app's default is 50) - so at full scale-out, pods x pool. Without PgBouncer
    that all lands on Postgres' max_connections; with it, the pods' total must
    fit PgBouncer's max_client_conn, and PgBouncer's own server connections
    (replicas x max_db_connections) must fit max_connections. The migration
    job connects directly, so it counts on Postgres' side either way.
  - ClickHouse inserts. Every pod that writes telemetry to ClickHouse (the
    telemetry writers when that tier is on, else the workers, else app) runs
    up to telemetryFanInMaxConcurrentInserts inserts at once; that total must
    stay under about 60% of max_concurrent_queries, so reads and merges still
    get a turn.

Each line names what was counted and the setting that fixes it. Only a warning,
in NOTES.txt, never a failure: these ceilings are reached only when every
autoscaled service is at its maximum at once, and an install that works today
must keep upgrading. An external database is checked once its limit is given
(externalPostgres.maxConnections, externalClickhouse.maxConcurrentQueries).
Tested in tests/capacity-budget-warnings_test.yaml.
*/}}
{{- define "oneuptime.capacityBudgetWarnings" -}}
{{- $V := .Values -}}
{{- $lines := list -}}
{{- if not $V.deployment.disableDeployments -}}
{{- $workerEnabled := eq (include "oneuptime.worker.enabled" (dict "Values" $V)) "true" -}}
{{- $twEnabled := eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" $V)) "true" -}}
{{- $ingestEnabled := eq (include "oneuptime.ingest.enabled" (dict "Values" $V)) "true" -}}
{{- $services := list -}}
{{- if $V.app.enabled -}}{{- $services = append $services (dict "Key" "app" "Svc" $V.app "Keda" true "StockDefault" 1) -}}{{- end -}}
{{- if $workerEnabled -}}{{- $services = append $services (dict "Key" "worker" "Svc" $V.worker "Keda" true "StockDefault" 1) -}}{{- end -}}
{{- if eq (include "oneuptime.criticalWorker.enabled" (dict "Values" $V)) "true" -}}{{- $services = append $services (dict "Key" "criticalWorker" "Svc" $V.criticalWorker "Keda" true "StockDefault" 2) -}}{{- end -}}
{{- if $ingestEnabled -}}{{- $services = append $services (dict "Key" "ingest" "Svc" $V.ingest "Keda" true "StockDefault" 2) -}}{{- end -}}
{{- if $twEnabled -}}{{- $services = append $services (dict "Key" "telemetryWriter" "Svc" $V.telemetryWriter "Keda" true "OwnHpaOnly" true "StockDefault" 2) -}}{{- end -}}
{{- if ($V.nginx).enabled -}}{{- $services = append $services (dict "Key" "nginx" "Svc" $V.nginx "Keda" false "StockDefault" 1) -}}{{- end -}}
{{- /* Postgres: what the pods can open. */ -}}
{{- $total := 0 -}}
{{- $parts := list -}}
{{- $podsByKey := dict -}}
{{- range $services -}}
{{- $pods := int (include "oneuptime.capacity.maxPods" (dict "Values" $V "Key" .Key "ServiceValues" .Svc "KedaCapable" .Keda "OwnHpaOnly" .OwnHpaOnly "StockDefault" .StockDefault "Fallback" $V.deployment.replicaCount)) -}}
{{- $_ := set $podsByKey .Key $pods -}}
{{- $poolSetting := include "oneuptime.deployment.databaseMaxOpenConnections" (dict "Values" $V "ServiceOverride" .Svc.databaseMaxOpenConnections) -}}
{{- $pool := 50 -}}
{{- if $poolSetting -}}{{- $pool = int $poolSetting -}}{{- end -}}
{{- $total = add $total (mul $pods $pool) -}}
{{- $parts = append $parts (printf "%s %d x %d" .Key $pods $pool) -}}
{{- end -}}
{{- $migratePoolSetting := include "oneuptime.deployment.databaseMaxOpenConnections" (dict "Values" $V) -}}
{{- $migratePool := 50 -}}
{{- if $migratePoolSetting -}}{{- $migratePool = int $migratePoolSetting -}}{{- end -}}
{{- /* Postgres: what it accepts, when the chart can know. */ -}}
{{- $pgLimit := 0 -}}
{{- $pgSource := "" -}}
{{- $cnpg := ($V.postgresOperator).cnpg | default dict -}}
{{- if include "oneuptime.postgres.onCnpg" . -}}
{{- $pgLimit = int (toString ((($cnpg.parameters | default dict).max_connections) | default "500")) -}}
{{- $scale := include "oneuptime.scale" . -}}
{{- if and $scale (eq $pgLimit 500) -}}
{{- $scaleCfg := include "oneuptime.scale.config" . | fromYaml -}}
{{- if gt (int ($scaleCfg.postgresMaxConnections | default 500)) 500 -}}{{- $pgLimit = int $scaleCfg.postgresMaxConnections -}}{{- end -}}
{{- end -}}
{{- $pgSource = "postgresOperator.cnpg.parameters.max_connections" -}}
{{- else if ($V.postgresql).enabled -}}
{{- $found := regexFind "(?m)^max_connections = [0-9]+" (include "oneuptime.postgresql.configuration" .) -}}
{{- if $found -}}{{- $pgLimit = int (regexFind "[0-9]+" $found) -}}{{- end -}}
{{- $pgSource = "max_connections in postgresql.primary.configuration" -}}
{{- else if ($V.externalPostgres).maxConnections -}}
{{- $pgLimit = int ($V.externalPostgres.maxConnections) -}}
{{- $pgSource = "externalPostgres.maxConnections" -}}
{{- end -}}
{{- $counted := join ", " $parts -}}
{{- if eq (include "oneuptime.pgbouncer.enabled" .) "true" -}}
{{- $pgbReplicas := int (include "oneuptime.effectiveReplicaCount" (dict "Values" $V "Service" "pgbouncer" "Configured" $V.pgbouncer.replicaCount "StockDefault" 1)) -}}
{{- $clientCap := mul $pgbReplicas (int $V.pgbouncer.maxClientConn) -}}
{{- if gt $total $clientCap -}}
{{- $lines = append $lines (printf "  - Postgres (through PgBouncer): at full scale-out the pods can open %d connections (%s, as pods x pool), and PgBouncer accepts %d (pgbouncer.replicaCount %d x pgbouncer.maxClientConn %d). Raise pgbouncer.maxClientConn or pgbouncer.replicaCount, or lower deployment.databaseMaxOpenConnections or the services' maxReplicas." $total $counted $clientCap $pgbReplicas (int $V.pgbouncer.maxClientConn)) -}}
{{- end -}}
{{- $maxDb := int (include "oneuptime.pgbouncer.effectiveMaxDbConnections" .) -}}
{{- $server := add (mul $pgbReplicas $maxDb) $migratePool -}}
{{- if and (gt $pgLimit 0) (gt $server $pgLimit) -}}
{{- $lines = append $lines (printf "  - Postgres: PgBouncer can open %d connections to it (pgbouncer.replicaCount %d x pgbouncer.maxDbConnections %d, plus %d for the migration job), and Postgres accepts %d (%s). Lower pgbouncer.maxDbConnections or pgbouncer.replicaCount, or raise max_connections." $server $pgbReplicas $maxDb $migratePool $pgLimit $pgSource) -}}
{{- end -}}
{{- else if gt $pgLimit 0 -}}
{{- $direct := add $total $migratePool -}}
{{- if gt $direct $pgLimit -}}
{{- $lines = append $lines (printf "  - Postgres: at full scale-out the pods can open %d connections (%s, as pods x pool, plus %d for the migration job), and Postgres accepts %d (%s). Turn on PgBouncer (pgbouncer.enabled: true), lower deployment.databaseMaxOpenConnections or the services' maxReplicas, or raise max_connections." $direct $counted $migratePool $pgLimit $pgSource) -}}
{{- end -}}
{{- end -}}
{{- /* ClickHouse: inserts at once, against ~60% of max_concurrent_queries. */ -}}
{{- $chLimit := 0 -}}
{{- $chSource := "" -}}
{{- $altinity := ($V.clickhouseOperator).altinity | default dict -}}
{{- if include "oneuptime.clickhouse.onAltinity" . -}}
{{- $chLimit = int (toString ((($altinity.settings | default dict).max_concurrent_queries) | default "100")) -}}
{{- $chSource = "clickhouseOperator.altinity.settings.max_concurrent_queries" -}}
{{- else if ($V.clickhouse).enabled -}}
{{- $chLimit = 100 -}}
{{- $found := regexFind "<max_concurrent_queries>[0-9]+</max_concurrent_queries>" (($V.clickhouse).configuration | default "") -}}
{{- if $found -}}{{- $chLimit = int (regexFind "[0-9]+" $found) -}}{{- end -}}
{{- $chSource = "<max_concurrent_queries> in clickhouse.configuration" -}}
{{- else if ($V.externalClickhouse).maxConcurrentQueries -}}
{{- $chLimit = int ($V.externalClickhouse.maxConcurrentQueries) -}}
{{- $chSource = "externalClickhouse.maxConcurrentQueries" -}}
{{- end -}}
{{- $inserter := "" -}}
{{- if $twEnabled -}}{{- $inserter = "telemetryWriter" -}}
{{- else if $workerEnabled -}}{{- $inserter = "worker" -}}
{{- else if $V.app.enabled -}}{{- $inserter = "app" -}}
{{- end -}}
{{- if and (gt $chLimit 0) $inserter -}}
{{- $inserterValues := index $V $inserter | default dict -}}
{{- $perPod := int ($inserterValues.telemetryFanInMaxConcurrentInserts | default 4) -}}
{{- $pods := int (get $podsByKey $inserter) -}}
{{- $inserts := mul $pods $perPod -}}
{{- $budget := div (mul $chLimit 60) 100 -}}
{{- if gt $inserts $budget -}}
{{- $fix := printf "Lower %s.telemetryFanInMaxConcurrentInserts or the most %s pods that can run, or raise max_concurrent_queries." $inserter $inserter -}}
{{- if ne $inserter "telemetryWriter" -}}
{{- $fix = printf "Turn on the telemetry writer tier (telemetryWriter.enabled: true), which keeps ClickHouse inserts at its own fixed replicaCount x 4 however far %s scales; or lower %s.telemetryFanInMaxConcurrentInserts or the most %s pods that can run, or raise max_concurrent_queries." $inserter $inserter $inserter -}}
{{- end -}}
{{- $lines = append $lines (printf "  - ClickHouse: at full scale-out %d %s pods x %d inserts = %d inserts at once, over the %d (60%% of max_concurrent_queries %d, %s) that leave room for reads and merges. %s" $pods $inserter $perPod $inserts $budget $chLimit $chSource $fix) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- join "\n" $lines -}}
{{- end -}}

{{/*
PodDisruptionBudget template for a stateless deployment.

Merges the global ".Values.podDisruptionBudget" defaults with an optional
per-service override object, then renders a policy/v1 PodDisruptionBudget that
selects the deployment by its "app: <release>-<service>" label (the same label
the Deployment uses, so the names line up across resource kinds).

minAvailable takes precedence over maxUnavailable when both resolve to a value
(the PDB spec permits only one). Empty / null values are treated as unset, so a
service can switch from the default maxUnavailable to minAvailable just by
setting minAvailable in its override. If neither resolves, nothing is rendered.

Usage:
  include "oneuptime.pdb" (dict
    "ServiceName" "app"
    "Override" $.Values.app.podDisruptionBudget
    "Release" $.Release
    "Values" $.Values)
*/}}
{{- define "oneuptime.pdb" -}}
{{- $g := .Values.podDisruptionBudget | default dict -}}
{{- $o := .Override | default dict -}}
{{- $enabled := $g.enabled -}}
{{- if not $enabled -}}
{{- $scale := include "oneuptime.scale" (dict "Values" .Values) -}}
{{- if $scale -}}
{{- $cfg := include "oneuptime.scale.config" (dict "Values" .Values) | fromYaml -}}
{{- if $cfg.pdbEnabled -}}{{- $enabled = true -}}{{- end -}}
{{- end -}}
{{- end -}}
{{- if hasKey $o "enabled" -}}{{- $enabled = $o.enabled -}}{{- end -}}
{{- if $enabled -}}
{{- $minAvailable := $g.minAvailable -}}
{{- $maxUnavailable := $g.maxUnavailable -}}
{{- if hasKey $o "minAvailable" -}}{{- $minAvailable = $o.minAvailable -}}{{- end -}}
{{- if hasKey $o "maxUnavailable" -}}{{- $maxUnavailable = $o.maxUnavailable -}}{{- end -}}
{{- $hasMin := and (not (kindIs "invalid" $minAvailable)) (ne ($minAvailable | toString) "") -}}
{{- $hasMax := and (not (kindIs "invalid" $maxUnavailable)) (ne ($maxUnavailable | toString) "") -}}
{{- if or $hasMin $hasMax }}
apiVersion: policy/v1
kind: PodDisruptionBudget
metadata:
  name: {{ printf "%s-%s" $.Release.Name $.ServiceName }}
  namespace: {{ $.Release.Namespace }}
  labels:
    app: {{ printf "%s-%s" $.Release.Name $.ServiceName }}
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
spec:
  {{- if $hasMin }}
  minAvailable: {{ $minAvailable }}
  {{- else }}
  maxUnavailable: {{ $maxUnavailable }}
  {{- end }}
  selector:
    matchLabels:
      app: {{ printf "%s-%s" $.Release.Name $.ServiceName }}
{{- end -}}
{{- end -}}
{{- end -}}


{{- define "oneuptime.pvc" }}
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: {{ printf "%s-%s" $.Release.Name $.Name  }}
  labels:
    appname: oneuptime
spec:
  accessModes:
    - ReadWriteMany # Use this for shared access
  storageClassName: {{ $.Values.global.storageClass }}
  resources:
    requests:
      storage: {{ $.Storage }}
{{- end }}


{{/*
Whether THIS release installs the bundled KEDA operator subchart. Returns the
string "true" or "" so it composes with `if`/`eq`.

This must agree with the `condition: keda.install,keda.enabled` on the keda
dependency in Chart.yaml, because Helm evaluates that condition itself and the
templates never see the result. Helm walks the comma-separated paths in order and
takes the FIRST one that resolves to an actual bool — a path that is absent, null
or a quoted string is skipped (with a warning, in the non-absent cases) and the
next path is tried. `kindIs "bool"` reproduces that test exactly; anything looser
(hasKey, a plain truthiness check, `default`) would disagree with Helm on a
`--set-string keda.install=true`, and the guard that reads this would then talk
about an operator that is not there, or stay silent about one that is. (`install:
~` cannot get this far — values.schema.json pins install to boolean — but the
test costs nothing and keeps this honest if that ever loosens.)

Usage: include "oneuptime.kedaOperatorInstalled" .   ($ or any ctx with .Values)
*/}}
{{- define "oneuptime.kedaOperatorInstalled" -}}
{{- $install := .Values.keda.enabled -}}
{{- if kindIs "bool" .Values.keda.install -}}
{{- $install = .Values.keda.install -}}
{{- end -}}
{{- if $install }}true{{ end -}}
{{- end }}


{{/*
Whether this release's KEDA objects have to wait for the KEDA it installs:
"true" when the bundled operator is part of the release, KEDA's custom resources
are rendered, the API server does not serve keda.sh/v1alpha1 yet, and the chart
is rendered against a real cluster (lookup can read kube-system - a release that
installs KEDA's ClusterRoles can read it; under `helm template` lookup returns
nothing). See keda-scaledobjects.yaml.
*/}}
{{- define "oneuptime.keda.applyAfterInstall" -}}
{{- if and .Values.keda.enabled (include "oneuptime.kedaOperatorInstalled" .) (not (.Capabilities.APIVersions.Has "keda.sh/v1alpha1")) -}}
{{- if lookup "v1" "Namespace" "" "kube-system" -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The post-install/post-upgrade hook that applies custom resources once the API
server serves their CRDs, for an operator this same install brings: KEDA's
(oneuptime.keda.applyAfterInstall) and CloudNativePG's
(oneuptime.cnpg.applyAfterInstall). Their subcharts ship the CRDs as templates,
and Helm maps every object of a release before it applies any, so a custom
resource cannot be part of the install that brings its CRD. This renders it
into a ConfigMap, with a ServiceAccount allowed to apply that kind in this
namespace only, and a Job that retries until the API server takes it. Helm
waits for the Job for as long as --timeout allows, so `helm install` returns
with the objects in place, and deletes the hook objects once it succeeds. The
objects carry Helm's ownership label and annotations, so the next upgrade,
which can map them, takes them into the release.

What the Job waits for is the CRD being served and, where the operator's
admission webhook fails closed (CloudNativePG's does), the operator answering
it. What takes longest is often the Job's own image, which kubelet pulls after
every other image of the install on a new node (it pulls one at a time by
default) - minutes on a slow network. So --timeout is the clock, and the Job's
own deadline only stops one Helm has given up on.

Weight is the Job's helm.sh/hook-weight (0 unless given); the objects it
needs come 5 before it. A database's objects (CloudNativePG's Cluster, the
Altinity operator's ClickHouseInstallation) are applied just before the
migrate Job (oneuptime.migrate.hookWeight), which waits for that database
when migrate.hook makes it a post-install or post-upgrade hook too: Helm runs
hooks one at a time, in weight order, and waits for each Job (#13023).

Usage: include "oneuptime.applyWhenServedJob" (dict "Root" . "Key" "keda"
  "Manifest" $manifest "ApiGroup" "keda.sh" "Resources" (list "scaledobjects")
  "What" "KEDA's ScaledObjects" "Crd" "scaledobjects.keda.sh")
*/}}
{{- define "oneuptime.applyWhenServedJob" }}
{{- $root := .Root }}
{{- $key := .Key }}
{{- $name := printf "%s-%s-apply" $root.Release.Name $key }}
{{- $weight := int (.Weight | default 0) }}
{{- $objectsWeight := sub $weight 5 | toString | quote }}
---
apiVersion: v1
kind: ServiceAccount
metadata:
  name: {{ $name }}
  namespace: {{ $root.Release.Namespace }}
  labels:
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  annotations:
    "helm.sh/hook": post-install,post-upgrade
    "helm.sh/hook-weight": {{ $objectsWeight }}
    "helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: {{ $name }}
  namespace: {{ $root.Release.Namespace }}
  labels:
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  annotations:
    "helm.sh/hook": post-install,post-upgrade
    "helm.sh/hook-weight": {{ $objectsWeight }}
    "helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded
rules:
  - apiGroups: [{{ .ApiGroup | quote }}]
    resources: [{{ range $i, $resource := .Resources }}{{ if $i }}, {{ end }}{{ $resource | quote }}{{ end }}]
    verbs: ["get", "list", "create", "update", "patch"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: {{ $name }}
  namespace: {{ $root.Release.Namespace }}
  labels:
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  annotations:
    "helm.sh/hook": post-install,post-upgrade
    "helm.sh/hook-weight": {{ $objectsWeight }}
    "helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: Role
  name: {{ $name }}
subjects:
  - kind: ServiceAccount
    name: {{ $name }}
    namespace: {{ $root.Release.Namespace }}
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: {{ $name }}
  namespace: {{ $root.Release.Namespace }}
  labels:
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  annotations:
    "helm.sh/hook": post-install,post-upgrade
    "helm.sh/hook-weight": {{ $objectsWeight }}
    "helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded
data:
  {{ $key }}.yaml: |
{{ .Manifest | indent 4 }}
---
apiVersion: batch/v1
kind: Job
metadata:
  name: {{ $name }}
  namespace: {{ $root.Release.Namespace }}
  labels:
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  annotations:
    "helm.sh/hook": post-install,post-upgrade
    "helm.sh/hook-weight": {{ $weight | toString | quote }}
    "helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded
spec:
  backoffLimit: 0
  # Long on purpose: helm's --timeout decides when the install gives up. This
  # only ends a Job that is still waiting after Helm stopped waiting for it.
  activeDeadlineSeconds: 1800
  template:
    metadata:
      labels:
        app.kubernetes.io/part-of: oneuptime
        appname: oneuptime
    spec:
      serviceAccountName: {{ $name }}
      restartPolicy: Never
      {{- include "oneuptime.securityContext.pod" (dict "Values" $root.Values "User" "kubectl" "Indent" 6) }}
      nodeSelector:
        {{- include "oneuptime.nodeSelector" (dict) | nindent 8 }}
      {{- if $root.Values.imagePullSecrets }}
      imagePullSecrets:
        {{- toYaml $root.Values.imagePullSecrets | nindent 8 }}
      {{- end }}
      containers:
        - name: apply
          image: {{ include "oneuptime.kubectlImage" $root | quote }}
          imagePullPolicy: {{ $root.Values.image.pullPolicy }}
          {{- include "oneuptime.securityContext.container" (dict "Values" $root.Values "Indent" 10) }}
          resources:
            {{- include "oneuptime.kubectlResources" $root | nindent 12 }}
          command:
            - /bin/bash
            - -c
            - |
              # The CRDs this release installs have just been created and take
              # a moment to be served, and an operator's webhook a little
              # longer to answer. Apply until the API server takes the objects.
              give_up_at=$(( $(date +%s) + 1500 ))
              attempt=1
              until kubectl apply -f /{{ $key }}/{{ $key }}.yaml; do
                if [ "$(date +%s)" -ge "$give_up_at" ]; then
                  echo "The API server still does not take {{ .What }}. Check that the CRD is there (kubectl get crd {{ .Crd }}) and that the operator's pods run, then run helm upgrade again: once the CRD is served, the upgrade applies these objects as part of the release." >&2
                  exit 1
                fi
                echo "The API server does not take {{ .What }} yet (attempt ${attempt}); trying again in 5 seconds."
                attempt=$((attempt + 1))
                sleep 5
              done
              echo "{{ .What }} are applied."
          volumeMounts:
            - name: {{ $key }}
              mountPath: /{{ $key }}
              readOnly: true
      volumes:
        - name: {{ $key }}
          configMap:
            name: {{ $name }}
{{- end }}

{{/*
Whether this release's CloudNativePG objects (the Cluster and its
ScheduledBackup) have to wait for the operator this install brings: "true"
when postgresOperator.cnpg.enabled installs the bundled operator, the API
server does not serve postgresql.cnpg.io/v1 yet, and the chart is rendered
against a real cluster (lookup reads kube-system; under `helm template` it
returns nothing). The operator's CRDs ship as templates, so on a cluster
without them the first install with the operator on used to abort with
`no matches for kind "Cluster"` and HelmChart/Docs/Postgres.md asked for the
CRDs to be applied by hand first. See postgresql-cnpg-cluster.yaml.
*/}}
{{- define "oneuptime.cnpg.applyAfterInstall" -}}
{{- if and (include "oneuptime.cnpg.on" .) (not (.Capabilities.APIVersions.Has "postgresql.cnpg.io/v1")) -}}
{{- if lookup "v1" "Namespace" "" "kube-system" -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The same for the Altinity operator's ClickHouseInstallation (#13023): "true"
when the release renders it (oneuptime.altinity.installationRendered), the API
server does not serve clickhouse.altinity.com/v1 yet, and the chart is
rendered against a real cluster. A new install has the operator's CRDs from
its subchart's crds/ directory, which Helm applies before it renders, so this
is an upgrade that turns the operator on and the built-in ClickHouse off at
once. See clickhouse-altinity-chi.yaml.
*/}}
{{- define "oneuptime.altinity.applyAfterInstall" -}}
{{- if and (include "oneuptime.altinity.installationRendered" .) (not (.Capabilities.APIVersions.Has "clickhouse.altinity.com/v1")) -}}
{{- if lookup "v1" "Namespace" "" "kube-system" -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{/*
KEDA ScaledObject template for metric-based autoscaling
Usage: include "oneuptime.kedaScaledObject" (dict "ServiceName" "service-name" "Release" .Release "Values" .Values "MetricsConfig" {...})

This helper emits TWO objects (a ScaledObject and a TriggerAuthentication) and is
included back to back, once per enabled tier. Both objects therefore MUST open
with their own `---`: Helm's manifest splitter only breaks documents on a `---`
line, so without the leading separator each TriggerAuthentication would be glued
into the same YAML document as the next include's ScaledObject, and on decode the
later duplicate top-level keys win — silently dropping the earlier object.
*/}}
{{- define "oneuptime.kedaScaledObject" }}
{{- if and .Values.keda.enabled .MetricsConfig.enabled (not .DisableAutoscaler) }}
---
apiVersion: keda.sh/v1alpha1
kind: ScaledObject
metadata:
  name: {{ printf "%s-%s-scaledobject" .Release.Name .ServiceName }}
  namespace: {{ .Release.Namespace }}
  labels:
    app: {{ printf "%s-%s" .Release.Name .ServiceName }}
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  annotations:
    meta.helm.sh/release-name: {{ .Release.Name }}
    meta.helm.sh/release-namespace: {{ .Release.Namespace }}
spec:
  scaleTargetRef:
    name: {{ printf "%s-%s" .Release.Name .ServiceName }}
  minReplicaCount: {{ .MetricsConfig.minReplicas }}
  maxReplicaCount: {{ .MetricsConfig.maxReplicas }}
  {{- /*
    KEDA reads pollingInterval and cooldownPeriod only to take a tier to and
    from zero replicas. Above zero the HPA asks KEDA for the metric itself and
    behavior.scaleDown below paces scaling down, so KEDA ignores both fields,
    and its admission webhook warns about them on every upgrade. Write them
    only when the tier can scale to zero. An unset minReplicas leaves
    minReplicaCount to KEDA's default, which is zero.
  */}}
  {{- if eq (int .MetricsConfig.minReplicas) 0 }}
  pollingInterval: {{ .MetricsConfig.pollingInterval }}
  cooldownPeriod: {{ .MetricsConfig.cooldownPeriod }}
  {{- end }}
  {{- if and .MetricsConfig.fallback (gt (int .MetricsConfig.fallback.replicas) 0) }}
  fallback:
    failureThreshold: {{ .MetricsConfig.fallback.failureThreshold | default 3 }}
    replicas: {{ .MetricsConfig.fallback.replicas }}
  {{- end }}
  {{- $globalBehavior := ((.Values.keda).behavior) | default dict }}
  {{- $tierBehavior := (.MetricsConfig.behavior) | default dict }}
  {{- $gUp := $globalBehavior.scaleUp | default dict }}
  {{- $tUp := $tierBehavior.scaleUp | default dict }}
  {{- $upStabilization := 30 }}
  {{- if not (kindIs "invalid" $gUp.stabilizationWindowSeconds) -}}{{- $upStabilization = int $gUp.stabilizationWindowSeconds -}}{{- end }}
  {{- if not (kindIs "invalid" $tUp.stabilizationWindowSeconds) -}}{{- $upStabilization = int $tUp.stabilizationWindowSeconds -}}{{- end }}
  {{- $upSelectPolicy := $tUp.selectPolicy | default $gUp.selectPolicy | default "Max" }}
  {{- $upPolicies := list (dict "type" "Percent" "value" 100 "periodSeconds" 60) (dict "type" "Pods" "value" 4 "periodSeconds" 60) }}
  {{- if $gUp.policies -}}{{- $upPolicies = $gUp.policies -}}{{- end }}
  {{- if $tUp.policies -}}{{- $upPolicies = $tUp.policies -}}{{- end }}
  {{- $gDown := $globalBehavior.scaleDown | default dict }}
  {{- $tDown := $tierBehavior.scaleDown | default dict }}
  {{- $downStabilization := 300 }}
  {{- if not (kindIs "invalid" $gDown.stabilizationWindowSeconds) -}}{{- $downStabilization = int $gDown.stabilizationWindowSeconds -}}{{- end }}
  {{- if not (kindIs "invalid" $tDown.stabilizationWindowSeconds) -}}{{- $downStabilization = int $tDown.stabilizationWindowSeconds -}}{{- end }}
  {{- $downSelectPolicy := $tDown.selectPolicy | default $gDown.selectPolicy | default "Max" }}
  {{- $downPolicies := list (dict "type" "Percent" "value" 15 "periodSeconds" 120) }}
  {{- if $gDown.policies -}}{{- $downPolicies = $gDown.policies -}}{{- end }}
  {{- if $tDown.policies -}}{{- $downPolicies = $tDown.policies -}}{{- end }}
  {{- $upPolicyList := list }}
  {{- range $upPolicies }}
    {{- $upPolicyList = append $upPolicyList (dict "type" .type "value" (int .value) "periodSeconds" (int .periodSeconds)) }}
  {{- end }}
  {{- $downPolicyList := list }}
  {{- range $downPolicies }}
    {{- $downPolicyList = append $downPolicyList (dict "type" .type "value" (int .value) "periodSeconds" (int .periodSeconds)) }}
  {{- end }}
  advanced:
    horizontalPodAutoscalerConfig:
      behavior:
        scaleUp:
          stabilizationWindowSeconds: {{ $upStabilization }}
          policies:
            {{- toYaml $upPolicyList | nindent 10 }}
          selectPolicy: {{ $upSelectPolicy }}
        scaleDown:
          stabilizationWindowSeconds: {{ $downStabilization }}
          policies:
            {{- toYaml $downPolicyList | nindent 10 }}
          selectPolicy: {{ $downSelectPolicy }}
  triggers:
    {{- range .MetricsConfig.triggers }}
    - type: metrics-api
      metadata:
        targetValue: {{ .threshold | quote }}
        url: http://{{ printf "%s-%s" $.Release.Name $.ServiceName }}:{{ .port }}{{ if .urlPath }}{{ .urlPath }}{{ else }}/metrics/queue-size{{ end }}
        valueLocation: {{ .valueLocation | default "queueSize" | squote }}
      # authenticationRef:
      #   name: {{ printf "%s-%s-trigger-auth" $.Release.Name $.ServiceName }}
    {{- end }}
    {{- if and .MetricsConfig.targetCPUUtilizationPercentage (gt (int .MetricsConfig.targetCPUUtilizationPercentage) 0) }}
    - type: cpu
      metricType: Utilization
      metadata:
        value: {{ .MetricsConfig.targetCPUUtilizationPercentage | quote }}
    {{- end }}
    {{- if and .MetricsConfig.targetMemoryUtilizationPercentage (gt (int .MetricsConfig.targetMemoryUtilizationPercentage) 0) }}
    - type: memory
      metricType: Utilization
      metadata:
        value: {{ .MetricsConfig.targetMemoryUtilizationPercentage | quote }}
    {{- end }}
---
apiVersion: keda.sh/v1alpha1
kind: TriggerAuthentication
metadata:
  name: {{ printf "%s-%s-trigger-auth" .Release.Name .ServiceName }}
  namespace: {{ .Release.Namespace }}
  labels:
    app: {{ printf "%s-%s" .Release.Name .ServiceName }}
    app.kubernetes.io/part-of: oneuptime
    app.kubernetes.io/managed-by: Helm
    appname: oneuptime
  annotations:
    meta.helm.sh/release-name: {{ .Release.Name }}
    meta.helm.sh/release-namespace: {{ .Release.Namespace }}
spec:
  {{- /*
    The cluster key the app compares (its ONEUPTIME_SECRET), from where the app
    gets it: an inline oneuptimeSecret wins over a Secret of the user's, as in
    oneuptime.env.oneuptimeSecret, and templates/secrets.yaml stores it in the
    release Secret exactly as the pods get it (#7337).
  */}}
  secretTargetRef:
    {{- if and (not .Values.oneuptimeSecret) (((.Values.externalSecrets).oneuptimeSecret).existingSecret).name }}
    - parameter: clusterkey
      name: {{ (((.Values.externalSecrets).oneuptimeSecret).existingSecret).name }}
      key: {{ (((.Values.externalSecrets).oneuptimeSecret).existingSecret).passwordKey }}
    {{- else }}
    - parameter: clusterkey
      name: {{ printf "%s-%s" .Release.Name "secrets" }}
      key: oneuptime-secret
    {{- end }}
{{- end }}
{{- end }}

{{/*
Fan-in telemetry writer knobs for pods that insert telemetry into ClickHouse
(app, worker, critical-worker and telemetry-writer). Defaults match
Common/Server/Utils/Telemetry/TelemetryFanInWriter.ts. Passed the tier's own
values map ($.Values.app, $.Values.worker or $.Values.telemetryWriter); read
through `dig` so a values file written before a knob existed still renders, and
`int64` so large counts and byte caps are never written in exponent form.
*/}}
{{- define "oneuptime.env.telemetryFanIn" }}
{{- $cfg := (. | default dict) -}}
- name: TELEMETRY_FANIN_MAX_BATCH_ROWS
  value: {{ dig "telemetryFanInMaxBatchRows" 100000 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY
  value: {{ dig "telemetryFanInMaxBatchRowsSessionReplay" 2000 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_MAX_WAIT_MS
  value: {{ dig "telemetryFanInMaxWaitMs" 5000 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS
  value: {{ dig "telemetryFanInMaxConcurrentInserts" 4 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_MAX_PENDING_ROWS
  value: {{ dig "telemetryFanInMaxPendingRows" 200000 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_MAX_BATCH_BYTES
  value: {{ dig "telemetryFanInMaxBatchBytes" 33554432 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_MAX_PENDING_BYTES
  value: {{ dig "telemetryFanInMaxPendingBytes" 134217728 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS
  value: {{ dig "telemetryFanInRetryMaxAttempts" 6 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_RETRY_BASE_DELAY_MS
  value: {{ dig "telemetryFanInRetryBaseDelayMs" 250 $cfg | int64 | squote }}
- name: TELEMETRY_FANIN_RETRY_MAX_DELAY_MS
  value: {{ dig "telemetryFanInRetryMaxDelayMs" 10000 $cfg | int64 | squote }}
{{- end }}

{{/*
TELEMETRY_WRITER_URL for pods that process telemetry ingest (app, worker).
Emitted only when the dedicated telemetry-writer tier is enabled: the fan-in
writer on these pods then ships ClickHouse inserts to that tier over HTTP, so
ClickHouse insert concurrency is (telemetryWriter.replicaCount x
telemetryWriter.telemetryFanInMaxConcurrentInserts) no matter how far the
worker fleet scales. The telemetry-writer pods themselves MUST NOT get this
var — its absence is what makes them insert directly (and they refuse to
serve inserts when it is set, to prevent forwarding loops).
*/}}
{{- define "oneuptime.env.telemetryWriterUrl" }}
{{- if eq (include "oneuptime.telemetryWriter.enabled" (dict "Values" $.Values)) "true" }}
- name: TELEMETRY_WRITER_URL
  value: http://{{ $.Release.Name }}-telemetry-writer.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}:{{ $.Values.telemetryWriter.ports.http }}
{{- end }}
{{- end }}
