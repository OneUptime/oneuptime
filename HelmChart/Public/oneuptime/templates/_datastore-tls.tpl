{{/*
TLS to a PostgreSQL, ClickHouse or Valkey you run yourself (#12856):
externalPostgres.ssl, externalClickhouse.tls and externalValkey.tls.

`enabled` turns TLS on by itself. The pods get DATABASE_SSL_ENABLED,
CLICKHOUSE_TLS_ENABLED (with CLICKHOUSE_IS_HOST_HTTPS) or VALKEY_TLS_ENABLED,
and with no CA they check the server's certificate against the public CAs
Node.js trusts, which sign the certificates of many managed databases. Before,
a TLS block with no CA (or client certificate and key) gave the pods no TLS
setting at all: they connected in plaintext, or, where the server requires
TLS, failed with an error that never said so.

The CA, client certificate and key come from `ca`, `cert` and `key`, which
templates/secrets.yaml stores in the chart's <release>-external-* Secret, or
from a Secret of yours, existingSecret.name, under its caKey, certKey and
keyKey (an empty key: none from it). Not both. PgBouncer, in front of
PostgreSQL, checks the server's certificate with the same CA and presents the
same client certificate and key (#13106).

PostgreSQL's certificate is checked when externalPostgres.ssl.verify (or
rejectUnauthorized, its other name) is true: DATABASE_SSL_REJECT_UNAUTHORIZED,
and PgBouncer's server_tls_sslmode verify-full. Left empty, it is checked on a
new install, and an install that runs already keeps what it does
(oneuptime.externalPostgres.sslVerify): helm install, the chart's findings and
OneUptime Health warn while it is not. ClickHouse's and Valkey's clients
always check theirs.
*/}}

{{/*
Where the CA, client certificate and key of one datastore come from, as YAML:
`existingSecret`, whether from a Secret of yours, and `ca`, `cert` and `key`,
each the `name` and `key` of a Secret, left out when not given. Nothing when
its TLS is off. Refuses values that cannot be what was meant.
  {{- $material := include "oneuptime.datastoreTls.material" (dict "Path" "externalPostgres.ssl" "Config" $.Values.externalPostgres.ssl "Secret" (printf "%s-external-postgres" $.Release.Name) "Keys" (dict "ca" "ssl-ca" "cert" "ssl-cert" "key" "ssl-key")) | fromYaml }}
Path is where Config sits in the values, for the messages; Secret and Keys
are the chart's Secret and the keys it stores ca, cert and key under.
*/}}
{{- define "oneuptime.datastoreTls.material" -}}
{{- $config := .Config | default dict -}}
{{- if $config.enabled -}}
{{- $existingSecret := $config.existingSecret | default dict -}}
{{- $secretName := trim (toString (default "" $existingSecret.name)) -}}
{{- $inline := list -}}
{{- range $item := list "ca" "cert" "key" -}}
{{- if trim (toString (default "" (index $config $item))) -}}
{{- $inline = append $inline (printf "%s.%s" $.Path $item) -}}
{{- end -}}
{{- end -}}
{{- if $secretName -}}
{{- if $inline -}}
{{- $named := join ", " $inline -}}
{{- if gt (len $inline) 1 -}}
{{- $named = printf "%s and %s" (join ", " (initial $inline)) (last $inline) -}}
{{- end -}}
{{- $cleared := list -}}
{{- range $inline -}}
{{- $cleared = append $cleared (printf "--set %s=\"\"" .) -}}
{{- end -}}
{{- fail (printf "%s.existingSecret.name is set, and so %s %s. Set one of them: to read the CA, client certificate and key from the Secret %s, clear %s (%s)." .Path (ternary "are" "is" (gt (len $inline) 1)) $named $secretName (ternary "them" "it" (gt (len $inline) 1)) (join " " $cleared)) -}}
{{- end -}}
{{- $keys := dict "ca" (trim (toString (default "" $existingSecret.caKey))) "cert" (trim (toString (default "" $existingSecret.certKey))) "key" (trim (toString (default "" $existingSecret.keyKey))) -}}
{{- if not (or $keys.ca $keys.cert $keys.key) -}}
{{- fail (printf "%s.existingSecret.name is set, but caKey, certKey and keyKey are all empty, so nothing would be read from the Secret %s. Set caKey to the key that holds the CA (ca.crt in a Secret cert-manager made), and certKey and keyKey to those of a client certificate and its key." .Path $secretName) -}}
{{- end -}}
{{- if and (or $keys.cert $keys.key) (not (and $keys.cert $keys.key)) -}}
{{- fail (printf "%s.existingSecret.certKey and keyKey go together: a client certificate is sent with its key. Set both (tls.crt and tls.key in a Secret of type kubernetes.io/tls), or neither." .Path) -}}
{{- end }}
existingSecret: true
{{- range $item := list "ca" "cert" "key" }}
{{- if index $keys $item }}
{{ $item }}:
  name: {{ $secretName | quote }}
  key: {{ index $keys $item | quote }}
{{- end }}
{{- end }}
{{- else }}
existingSecret: false
{{- range $item := list "ca" "cert" "key" }}
{{- if trim (toString (default "" (index $config $item))) }}
{{ $item }}:
  name: {{ $.Secret | quote }}
  key: {{ index $.Keys $item | quote }}
{{- end }}
{{- end }}
{{- end }}
{{- end -}}
{{- end -}}

{{- define "oneuptime.externalPostgres.tlsMaterial" -}}
{{- include "oneuptime.datastoreTls.material" (dict "Path" "externalPostgres.ssl" "Config" .Values.externalPostgres.ssl "Secret" (printf "%s-external-postgres" .Release.Name) "Keys" (dict "ca" "ssl-ca" "cert" "ssl-cert" "key" "ssl-key")) -}}
{{- end -}}

{{- define "oneuptime.externalClickhouse.tlsMaterial" -}}
{{- include "oneuptime.datastoreTls.material" (dict "Path" "externalClickhouse.tls" "Config" .Values.externalClickhouse.tls "Secret" (printf "%s-external-clickhouse" .Release.Name) "Keys" (dict "ca" "tls-ca" "cert" "tls-cert" "key" "tls-key")) -}}
{{- end -}}

{{- define "oneuptime.externalValkey.tlsMaterial" -}}
{{- $externalValkey := include "oneuptime.externalValkey" . | fromYaml -}}
{{- include "oneuptime.datastoreTls.material" (dict "Path" "externalValkey.tls" "Config" $externalValkey.tls "Secret" (printf "%s-external-valkey" .Release.Name) "Keys" (dict "ca" "tls-ca" "cert" "tls-cert" "key" "tls-key")) -}}
{{- end -}}

{{/*
The variables that turn a datastore's TLS on, and those that read its CA,
client certificate and key from a Secret of yours. oneuptime.env renders the
ones of the chart's own Secret, from ca, cert and key, where it always has.
  {{ include "oneuptime.datastoreTls.env" (dict "Prefix" "DATABASE_SSL" "Material" $material) }}
*/}}
{{- define "oneuptime.datastoreTls.env" -}}
- name: {{ .Prefix }}_ENABLED
  value: "true"
{{- if .Material.existingSecret }}
{{- range $item := list "ca" "cert" "key" }}
{{- with index $.Material $item }}
- name: {{ $.Prefix }}_{{ upper $item }}
  valueFrom:
    secretKeyRef:
      name: {{ .name | quote }}
      key: {{ .key | quote }}
{{- end }}
{{- end }}
{{- end }}
{{- end -}}

{{/*
"true" when OneUptime checks PostgreSQL's certificate, else "false":
externalPostgres.ssl.verify, or rejectUnauthorized, its other name. Left
empty, "true" when no CA, client certificate or key is given. With one, a
new install checks, and an install that runs already keeps what it does, as
a certificate that does not pass would cut OneUptime off from its database
(#13107):
  - "true" while the ConfigMap <release>-external-postgres-tls says the
    install checks: templates/external-postgres-tls.yaml keeps it while it
    does, so a helm upgrade goes on checking;
  - "true" on a helm install against a real cluster;
  - "false" on an upgrade without it: an install from before, when a CA meant
    not checked, connects as it did. Under helm template (Argo CD) nothing
    can be read, and a new install cannot be told from one of those: "false"
    too. helm install, the chart's findings and OneUptime Health warn.
Core lookups only, as oneuptime.env.runtime's context has no Capabilities.
*/}}
{{- define "oneuptime.externalPostgres.sslVerify" -}}
{{- $ssl := .Values.externalPostgres.ssl | default dict -}}
{{- $verify := $ssl.verify -}}
{{- $rejectUnauthorized := $ssl.rejectUnauthorized -}}
{{- if and (not (kindIs "invalid" $verify)) (not (kindIs "invalid" $rejectUnauthorized)) (ne (toString $verify) (toString $rejectUnauthorized)) -}}
{{- fail (printf "externalPostgres.ssl.verify is %s, but externalPostgres.ssl.rejectUnauthorized is %s: they are two names of one setting, whether OneUptime checks PostgreSQL's certificate. Set one of them." (toString $verify) (toString $rejectUnauthorized)) -}}
{{- end -}}
{{- if not (kindIs "invalid" $verify) -}}
{{- toString $verify -}}
{{- else if not (kindIs "invalid" $rejectUnauthorized) -}}
{{- toString $rejectUnauthorized -}}
{{- else -}}
{{- $material := include "oneuptime.externalPostgres.tlsMaterial" . | fromYaml -}}
{{- if not (or (hasKey $material "ca") (hasKey $material "cert") (hasKey $material "key")) -}}
true
{{- else if eq (toString (dig "data" "verify" "" ((lookup "v1" "ConfigMap" .Release.Namespace (printf "%s-external-postgres-tls" .Release.Name)) | default dict))) "true" -}}
true
{{- else if and .Release.IsInstall (lookup "v1" "Namespace" "" "kube-system") -}}
true
{{- else -}}
false
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The sslmode PgBouncer connects to an externalPostgres with:
pgbouncer.serverTls.sslmode when set, else verify-full when OneUptime checks
the certificate, and require (encrypted, not checked) when it does not.
*/}}
{{- define "oneuptime.pgbouncer.serverTlsSslmode" -}}
{{- $sslmode := trim (toString (default "" ((.Values.pgbouncer).serverTls).sslmode)) -}}
{{- if $sslmode -}}
{{- $sslmode -}}
{{- else if eq (include "oneuptime.externalPostgres.sslVerify" .) "true" -}}
verify-full
{{- else -}}
require
{{- end -}}
{{- end -}}

{{/*
PgBouncer's server_tls_sslmode when PgBouncer reaches an externalPostgres over
TLS without checking its certificate (require, prefer, allow or disable),
else nothing: for NOTES.txt and the chart's findings (#13106).
*/}}
{{- define "oneuptime.pgbouncer.serverTlsUnchecked" -}}
{{- if and (not .Values.postgresql.enabled) (not (include "oneuptime.cnpg.on" .)) .Values.externalPostgres.ssl.enabled (eq (include "oneuptime.pgbouncer.enabled" .) "true") -}}
{{- $sslmode := include "oneuptime.pgbouncer.serverTlsSslmode" . -}}
{{- if not (has $sslmode (list "verify-ca" "verify-full")) -}}
{{- $sslmode -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
helm install's warning when an externalPostgres reached over TLS is not
checked: by OneUptime (externalPostgres.ssl.verify off), or by PgBouncer
in front of it (a pgbouncer.serverTls.sslmode that does not verify).
OneUptime Health says the same of the app's own connection.
*/}}
{{- define "oneuptime.datastoreTls.notes" -}}
{{- if and (not .Values.postgresql.enabled) (not (include "oneuptime.cnpg.on" .)) .Values.externalPostgres.ssl.enabled -}}
{{- $verify := eq (include "oneuptime.externalPostgres.sslVerify" .) "true" -}}
{{- $material := include "oneuptime.externalPostgres.tlsMaterial" . | fromYaml -}}
{{- $pgbouncer := eq (include "oneuptime.pgbouncer.enabled" .) "true" -}}
{{- $sslmode := include "oneuptime.pgbouncer.serverTlsSslmode" . -}}
{{- $pgbouncerUnchecked := ne (include "oneuptime.pgbouncer.serverTlsUnchecked" .) "" -}}
{{- if not $verify }}

WARNING: OneUptime connects to your PostgreSQL over TLS without checking its certificate{{ if $pgbouncerUnchecked }}, and so does PgBouncer (server_tls_sslmode {{ $sslmode }}){{ end }}: whoever can get between them can pose as the database and read what OneUptime sends it.{{ if hasKey $material "ca" }} The CA you gave is not used.{{ end }} Set externalPostgres.ssl.verify: true, and only a certificate that {{ ternary "this CA" "a public CA" (hasKey $material "ca") }} signed for its host is accepted{{ if $pgbouncer }}, by PgBouncer too{{ end }}.
{{- else if $pgbouncerUnchecked }}

WARNING: PgBouncer connects to your PostgreSQL with server_tls_sslmode {{ $sslmode }} (pgbouncer.serverTls.sslmode), which does not check its certificate, though externalPostgres.ssl.verify is true. OneUptime's pods connect through PgBouncer, so whoever can get between PgBouncer and PostgreSQL can pose as the database. Set pgbouncer.serverTls.sslmode to verify-full, or leave it empty: with verify on, it is verify-full.
{{- end }}
{{- end -}}
{{- end -}}
