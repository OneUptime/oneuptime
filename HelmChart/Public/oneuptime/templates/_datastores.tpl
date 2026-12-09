{{/*
The PostgreSQL, ClickHouse and Valkey OneUptime connects to (#12857).

Refuses values that point OneUptime at none, with the value to set, and
renders nothing:
  {{- include "oneuptime.validateDatastores" $ }}
With a built-in database off (postgresql.enabled, clickhouse.enabled or
valkey.enabled false) and no operator running it (postgresOperator.cnpg,
clickhouseOperator.altinity), the pods connect to the host external*.host
names. Left empty, DATABASE_HOST, CLICKHOUSE_HOST and VALKEY_HOST rendered
empty, the app fell back to the host names of Docker Compose (postgres,
clickhouse, redis), and every pod failed with `getaddrinfo ENOTFOUND
postgres`, a host nobody set. A DATABASE_HOST, CLICKHOUSE_HOST, VALKEY_HOST or
REDIS_HOST in the chart-wide extraEnv sets the host as well, and a cache
reached through Sentinel (externalValkey.sentinel) needs none.
*/}}
{{- define "oneuptime.validateDatastores" -}}
{{- $extraEnvNames := list -}}
{{- range (.Values.extraEnv | default list) -}}
{{- if kindIs "map" . -}}
{{- $extraEnvNames = append $extraEnvNames (toString (default "" .name)) -}}
{{- end -}}
{{- end -}}
{{- $problems := list -}}
{{- $cnpg := ((.Values.postgresOperator | default dict).cnpg | default dict).enabled -}}
{{- $postgresHost := trim (toString (default "" (.Values.externalPostgres | default dict).host)) -}}
{{- if not (or (.Values.postgresql | default dict).enabled $cnpg $postgresHost (has "DATABASE_HOST" $extraEnvNames)) -}}
{{- $problems = append $problems "postgresql.enabled is false, so the chart runs no PostgreSQL, but externalPostgres.host is empty: OneUptime would look for one at the host name postgres. Set externalPostgres.host to the address of your PostgreSQL, with externalPostgres.port, username, database, and password or existingSecret.name; or set postgresql.enabled back to true, or postgresOperator.cnpg.enabled to true for one the CloudNativePG operator runs." -}}
{{- end -}}
{{- $altinity := ((.Values.clickhouseOperator | default dict).altinity | default dict).enabled -}}
{{- $clickhouseHost := trim (toString (default "" (.Values.externalClickhouse | default dict).host)) -}}
{{- if not (or (.Values.clickhouse | default dict).enabled $altinity $clickhouseHost (has "CLICKHOUSE_HOST" $extraEnvNames)) -}}
{{- $problems = append $problems "clickhouse.enabled is false, so the chart runs no ClickHouse, but externalClickhouse.host is empty: OneUptime would look for one at the host name clickhouse. Set externalClickhouse.host to the address of your ClickHouse, with externalClickhouse.port, username, database, and password or existingSecret.name; or set clickhouse.enabled back to true, or clickhouseOperator.altinity.enabled to true for one the Altinity operator runs." -}}
{{- end -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- $externalValkey := include "oneuptime.externalValkey" . | fromYaml -}}
{{- $valkeyHost := trim (toString (default "" $externalValkey.host)) -}}
{{- $sentinel := ($externalValkey.sentinel | default dict).enabled -}}
{{- if not (or $valkey.enabled $valkeyHost $sentinel (has "VALKEY_HOST" $extraEnvNames) (has "REDIS_HOST" $extraEnvNames)) -}}
{{- $problems = append $problems "valkey.enabled is false, so the chart runs no Valkey, but externalValkey.host is empty: OneUptime would look for one at the host name redis. Set externalValkey.host to the address of your Valkey or Redis, with externalValkey.port, and password or existingSecret.name, or reach it through Sentinel with externalValkey.sentinel; or set valkey.enabled back to true." -}}
{{- end -}}
{{- if $problems -}}
{{- fail (join " " $problems) -}}
{{- end -}}
{{- end -}}

{{/*
The Secret and key the password of a database you run yourself comes from, as
YAML with `name` and `key`, or nothing when it has no password:
  {{- include "oneuptime.externalPasswordSecret" (dict "Path" "externalPostgres" "Config" $.Values.externalPostgres "Secret" (printf "%s-external-postgres" $.Release.Name)) }}
Path is where Config sits in the values, for the message; Secret is the
chart's Secret templates/secrets.yaml stores an inline password in, under
`password`.

existingSecret.name names a Secret of yours, read under
existingSecret.passwordKey, or under `password` when that is empty: an empty
key rendered `key:` empty, which the API server refused with a field path
(#12857). Setting both the password and existingSecret.name is refused, as it
is for the built-in PostgreSQL (oneuptime.postgresql.existingSecretName): the
variable rendered two valueFrom, and the Secret won without a word.
*/}}
{{- define "oneuptime.externalPasswordSecret" -}}
{{- $config := .Config | default dict -}}
{{- $existingSecret := $config.existingSecret | default dict -}}
{{- $existing := trim (toString (default "" $existingSecret.name)) -}}
{{- if and $existing $config.password -}}
{{- fail (printf "%s.password and %s.existingSecret.name are both set. Set one of them: to read the password from the Secret %s, clear password (--set %s.password=\"\")." .Path .Path $existing .Path) -}}
{{- end -}}
{{- if $existing -}}
name: {{ $existing | quote }}
key: {{ trim (toString (default "" $existingSecret.passwordKey)) | default "password" | quote }}
{{- else if $config.password -}}
name: {{ .Secret | quote }}
key: password
{{- end -}}
{{- end -}}
