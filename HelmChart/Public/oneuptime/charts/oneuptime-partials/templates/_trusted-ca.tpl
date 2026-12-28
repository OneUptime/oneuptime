{{/*
Your own certificate authorities, with one value (#12974): ssl.trustedCaBundle.
An SMTP relay, an SSO provider, a webhook, a monitored site or a proxy that
inspects TLS, whose certificate an authority of your own signed.

Before this value, trusting one took extraVolumes, extraVolumeMounts and
extraEnv, the same three again under globalRunner.*, and a rebuilt probe image
for synthetic monitors' browsers; ssl.skipVerification, which turns every
check off, was one line. Now the bundle, in one of three places, is mounted in
every pod that runs OneUptime's code - the app, worker, telemetry writer,
ingest, nginx (its Node.js sidecar), home, the test server, the migrate Job,
the ENCRYPTION_SECRET rotation Job, the e2e cron, the global Runner, the
probes and the SIP Voice Gateway - at MOUNT_PATH, and NODE_EXTRA_CA_CERTS
points at it. Standalone ClickHouse and Altinity ClickHouseInstallation pods
also mount the bundle with a config.d/trusted-ca.xml OpenSSL client drop-in
so S3 / Ceph RGW / MinIO backups and cold tiering trust the internal CA, and
bundled ClamAV mounts it with CURL_CA_BUNDLE and SSL_CERT_FILE so internal-CA
HTTPS signature mirrors work out of the box. Node.js
then trusts it besides the public certificate authorities, and each probe
hands it to its synthetic monitors' browsers as it starts
(Probe/Utils/Monitors/SyntheticRuntime/SyntheticBrowserTrust.ts).

  - pem: the certificates themselves. The chart keeps them in a ConfigMap of
    its own, named after what it holds, so a change rolls every pod.
  - existingConfigMap or existingSecret, with key: one of yours, in the
    release's namespace. Pods read it as they start, so restart them after
    you change it.

The volume is optional to the pods: a ConfigMap or Secret that is not there
leaves OneUptime up, trusting the public certificate authorities only, and
OneUptime Health says the file could not be read. So the migrate Job, a
pre-upgrade hook with migrate.hook, starts before the ConfigMap of a new pem
is made, rather than wait for it while helm upgrade waits for the Job.

  - oneuptime.trustedCa.source: kind (configMap or secret), name and key of
    where the bundle is; nothing without one. It fails for more than one of
    the three, and for a pem that holds no certificate or holds a private key.
  - oneuptime.trustedCa.entries: the volume, mount or variable (Kind: volume,
    volumeMount, env) the merge helpers in _helpers.tpl add to a pod's extra
    lists when given Root. An entry of the same name (mountPath for a mount)
    in extraVolumes, extraVolumeMounts or extraEnv, chart-wide or the
    service's own, wins: an install that trusted its CA through those lists
    before keeps what it set.

tests/trusted-ca_test.yaml holds them to it.
*/}}

{{- define "oneuptime.trustedCa.mountPath" -}}/etc/oneuptime/trusted-ca{{- end -}}

{{- define "oneuptime.trustedCa.fileName" -}}ca-certificates.pem{{- end -}}

{{- define "oneuptime.trustedCa.volumeName" -}}oneuptime-trusted-ca-certificates{{- end -}}

{{- define "oneuptime.trustedCa.source" -}}
{{- $bundle := (.Values.ssl | default dict).trustedCaBundle | default dict -}}
{{- $pem := trim (toString ($bundle.pem | default "")) -}}
{{- $configMap := trim (toString ($bundle.existingConfigMap | default "")) -}}
{{- $secret := trim (toString ($bundle.existingSecret | default "")) -}}
{{- $key := trim (toString ($bundle.key | default "ca.crt")) -}}
{{- $set := list -}}
{{- if $pem -}}{{- $set = append $set "pem" -}}{{- end -}}
{{- if $configMap -}}{{- $set = append $set "existingConfigMap" -}}{{- end -}}
{{- if $secret -}}{{- $set = append $set "existingSecret" -}}{{- end -}}
{{- if gt (len $set) 1 -}}
{{- fail (printf "ssl.trustedCaBundle: set one of pem, existingConfigMap and existingSecret, not %s. Clear the others." (join " and " $set)) -}}
{{- end -}}
{{- if $pem -}}
{{- if not (contains "-----BEGIN CERTIFICATE-----" $pem) -}}
{{- fail "ssl.trustedCaBundle.pem holds no certificate: give your certificate authorities' certificates in PEM form, each one starting with -----BEGIN CERTIFICATE-----." -}}
{{- end -}}
{{- if regexMatch "-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----" $pem -}}
{{- fail "ssl.trustedCaBundle.pem holds a private key, which every pod would get: keep only the certificate authorities' certificates in it." -}}
{{- end }}
kind: configMap
name: {{ printf "%s-trusted-ca-%s" .Release.Name (sha256sum $pem | trunc 10) }}
key: {{ include "oneuptime.trustedCa.fileName" . }}
chartOwned: true
{{- else if $configMap }}
kind: configMap
name: {{ $configMap | quote }}
key: {{ $key | quote }}
{{- else if $secret }}
kind: secret
name: {{ $secret | quote }}
key: {{ $key | quote }}
{{- end }}
{{- end -}}

{{- define "oneuptime.trustedCa.entries" -}}
{{- if .Root -}}
{{- $source := include "oneuptime.trustedCa.source" .Root | fromYaml -}}
{{- if $source.name -}}
{{- $keyField := ternary "mountPath" "name" (eq .Kind "volumeMount") -}}
{{- $taken := dict -}}
{{- range (concat (.Global | default list) (.Service | default list)) -}}
{{- if and (kindIs "map" .) (get . $keyField) -}}
{{- $_ := set $taken (toString (get . $keyField)) true -}}
{{- end -}}
{{- end -}}
{{- $volumeName := include "oneuptime.trustedCa.volumeName" .Root -}}
{{- $mountPath := include "oneuptime.trustedCa.mountPath" .Root -}}
{{- $fileName := include "oneuptime.trustedCa.fileName" .Root -}}
{{- $entry := dict -}}
{{- if eq .Kind "env" -}}
{{- $entry = dict "name" "NODE_EXTRA_CA_CERTS" "value" (printf "%s/%s" $mountPath $fileName) -}}
{{- else if eq .Kind "volumeMount" -}}
{{- $entry = dict "name" $volumeName "mountPath" $mountPath "readOnly" true -}}
{{- else -}}
{{- $items := list (dict "key" $source.key "path" $fileName) -}}
{{- if eq $source.kind "secret" -}}
{{- $entry = dict "name" $volumeName "secret" (dict "secretName" $source.name "items" $items "optional" true) -}}
{{- else -}}
{{- $entry = dict "name" $volumeName "configMap" (dict "name" $source.name "items" $items "optional" true) -}}
{{- end -}}
{{- end -}}
{{- if not (hasKey $taken (toString (get $entry $keyField))) -}}
{{- toYaml (list $entry) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.trustedCa.clickhouseXml" -}}
{{- $mountPath := include "oneuptime.trustedCa.mountPath" . -}}
{{- $fileName := include "oneuptime.trustedCa.fileName" . -}}
<clickhouse>
    <openSSL>
        <client>
            <caConfig>{{ printf "%s/%s" $mountPath $fileName }}</caConfig>
            <loadDefaultCAFile>true</loadDefaultCAFile>
        </client>
    </openSSL>
</clickhouse>
{{- end -}}
