{{/*
The Secrets that hold what the chart generates for a release: its keys
(<release>-secrets) and the passwords of the databases it runs. One list, as
YAML, so that every place that writes or reads them agrees on their names,
their metadata and the order a key's value is chosen in:

  secrets:
    - name: <the Secret's name>
      namespace: <its namespace>
      type: Opaque | kubernetes.io/basic-auth
      labels: { ... }            # the Secret's own labels, none for some
      fixed: { key: value }      # keys with a set value, such as a username
      keys:
        - key: <key>
          setting: <the value that sets it, such as encryptionSecret>
          value: <value>         # only when set in the values
          fallback:              # only where an older Secret may hold it
            secret: <name>
            key: <key>

A key is left out when a Secret of the user's serves it (externalSecrets,
probes.<name>.existingSecret, globalRunner.existingSecret, and the databases'
auth.existingSecret, which leave their whole Secret out). A key with a value
holds the value exactly as the pods use it.

Every other key's value is chosen in one order, on install and upgrade alike
(oneuptime.generatedSecretValue): the copy the Secret already holds, then the
fallback's, then a new random one. `helm uninstall` leaves these Secrets in
place (helm.sh/resource-policy: keep), and the databases' volumes with them,
so a later install under the same name and namespace finds them and keeps
their values: the encryption key the data was written with, and the
passwords the databases were set up with. Until #12852 an install made new
ones regardless, which locked OneUptime out of its own databases and data.

templates/secrets.yaml renders them, and NOTES.txt says which ones an install
reused (oneuptime.reusedSecrets). With secrets.generateInCluster, or gitops:
argocd, none is rendered: the hook Job of templates/secrets-generate-job.yaml
makes them in the cluster, in the same order, because `helm template`, which
Argo CD renders with, cannot read the copies the cluster keeps (#12853).
*/}}
{{- define "oneuptime.generatedSecrets" -}}
{{- $secrets := list -}}
{{- $release := .Release.Name -}}
{{- $namespace := .Release.Namespace -}}

{{- /* The release's keys. */ -}}
{{- $keys := list -}}
{{- $externalSecrets := .Values.externalSecrets | default dict -}}
{{- range $setting := list (list "oneuptimeSecret" "oneuptime-secret") (list "registerProbeKey" "register-probe-key") (list "encryptionSecret" "encryption-secret") -}}
{{- $value := index $.Values (index $setting 0) -}}
{{- if $value -}}
{{- $keys = append $keys (dict "key" (index $setting 1) "setting" (index $setting 0) "value" (toString $value | trim)) -}}
{{- else if not (((index $externalSecrets (index $setting 0)) | default dict).existingSecret | default dict).name -}}
{{- $keys = append $keys (dict "key" (index $setting 1) "setting" (index $setting 0)) -}}
{{- end -}}
{{- end -}}
{{- /* The token of the sign-up that creates a new server's admin (#12837; NOTES.txt says how to read it). No value sets it: a Secret of the user's can. */ -}}
{{- if not ((($externalSecrets.setupToken | default dict).existingSecret | default dict).name) -}}
{{- $keys = append $keys (dict "key" "setup-token" "setting" "externalSecrets.setupToken") -}}
{{- end -}}
{{- range $name, $probe := .Values.probes -}}
{{- $probe = $probe | default dict -}}
{{- if $probe.key -}}
{{- $keys = append $keys (dict "key" (printf "probe-%s" $name) "setting" (printf "probes.%s.key" $name) "value" (toString $probe.key | trim)) -}}
{{- else if not (($probe.existingSecret | default dict).name) -}}
{{- $keys = append $keys (dict "key" (printf "probe-%s" $name) "setting" (printf "probes.%s.key" $name)) -}}
{{- end -}}
{{- end -}}
{{- $globalRunner := .Values.globalRunner | default dict -}}
{{- /* globalRunner.key set in the values is kept here too, as the other keys are, so that no pod spec holds it (#12865). */ -}}
{{- if and $globalRunner.enabled $globalRunner.key -}}
{{- $keys = append $keys (dict "key" "global-runner-key" "setting" "globalRunner.key" "value" (toString $globalRunner.key | trim)) -}}
{{- else if and $globalRunner.enabled (not (($globalRunner.existingSecret | default dict).name)) -}}
{{- $keys = append $keys (dict "key" "global-runner-key" "setting" "globalRunner.key") -}}
{{- end -}}
{{- /*
  The cold tier's credentials set in the values (clickhouse.tieredStorage for
  the ClickHouse the chart runs, clickhouseOperator.altinity.storage for the
  Altinity operator's), which the ClickHouse pods read from here (#12865):
  see oneuptime.clickhouse.tieredStorageInline in templates/_helpers.tpl.
*/ -}}
{{- $coldTiers := list -}}
{{- /* With the StatefulSet, and with the installation, whenever each renders (templates/_database-operators.tpl). */ -}}
{{- if and (include "oneuptime.clickhouse.standalone" .) (.Values.clickhouse.tieredStorage | default dict).enabled -}}
{{- $coldTiers = append $coldTiers (dict "Storage" .Values.clickhouse.tieredStorage "KeyPrefix" "clickhouse-tiered-storage" "ValuePrefix" "clickhouse.tieredStorage") -}}
{{- end -}}
{{- if and (include "oneuptime.altinity.on" .) (.Values.clickhouseOperator.altinity.storage | default dict).enabled -}}
{{- $coldTiers = append $coldTiers (dict "Storage" .Values.clickhouseOperator.altinity.storage "KeyPrefix" "clickhouse-altinity-storage" "ValuePrefix" "clickhouseOperator.altinity.storage") -}}
{{- end -}}
{{- range $coldTier := $coldTiers -}}
{{- range $key, $credential := include "oneuptime.clickhouse.tieredStorageInline" $coldTier | fromJson -}}
{{- $keys = append $keys (dict "key" $key "setting" $credential.setting "value" $credential.value) -}}
{{- end -}}
{{- end -}}
{{- $secrets = append $secrets (dict "name" (printf "%s-secrets" $release) "namespace" $namespace "type" "Opaque" "labels" dict "fixed" dict "keys" $keys) -}}

{{- /*
  The cache Valkey's password. This Secret was <release>-redis, keyed
  redis-password, until 13.0.0: a release from before carries that one over.
*/ -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- if and $valkey.enabled (not $valkey.auth.existingSecret.name) -}}
{{- $entry := dict "key" "valkey-password" "setting" "valkey.auth.password" "fallback" (dict "secret" (printf "%s-redis" $release) "key" "redis-password") -}}
{{- if $valkey.auth.password -}}
{{- $_ := set $entry "value" (toString $valkey.auth.password) -}}
{{- end -}}
{{- $labels := dict "app" (printf "%s-valkey" $release) "app.kubernetes.io/part-of" "oneuptime" "app.kubernetes.io/managed-by" "Helm" "app.kubernetes.io/component" "valkey" "appname" "oneuptime" -}}
{{- $secrets = append $secrets (dict "name" (printf "%s-valkey" $release) "namespace" $namespace "type" "Opaque" "labels" $labels "fixed" dict "keys" (list $entry)) -}}
{{- end -}}

{{- /* The queue Valkey's password (valkey.queue). */ -}}
{{- $queueValkey := include "oneuptime.valkeyQueue" . | fromYaml -}}
{{- if and $queueValkey.enabled (not $queueValkey.auth.existingSecret.name) -}}
{{- $entry := dict "key" "valkey-password" "setting" "valkey.queue.auth.password" -}}
{{- if $queueValkey.auth.password -}}
{{- $_ := set $entry "value" (toString $queueValkey.auth.password) -}}
{{- end -}}
{{- $labels := dict "app" (printf "%s-valkey-queue" $release) "app.kubernetes.io/part-of" "oneuptime" "app.kubernetes.io/managed-by" "Helm" "app.kubernetes.io/component" "valkey-queue" "appname" "oneuptime" -}}
{{- $secrets = append $secrets (dict "name" (printf "%s-valkey-queue" $release) "namespace" $namespace "type" "Opaque" "labels" $labels "fixed" dict "keys" (list $entry)) -}}
{{- end -}}

{{- /* The built-in PostgreSQL's password. */ -}}
{{- if and (include "oneuptime.postgres.standalone" .) (not (include "oneuptime.postgresql.existingSecretName" .)) -}}
{{- $entry := dict "key" "postgres-password" "setting" "postgresql.auth.postgresPassword" -}}
{{- $password := .Values.postgresql.auth.postgresPassword | default .Values.postgresql.auth.password -}}
{{- if $password -}}
{{- $_ := set $entry "value" (toString $password) -}}
{{- end -}}
{{- $labels := dict "app" (printf "%s-postgresql" $release) "app.kubernetes.io/part-of" "oneuptime" "app.kubernetes.io/managed-by" "Helm" "app.kubernetes.io/component" "postgresql" "appname" "oneuptime" -}}
{{- $secrets = append $secrets (dict "name" (printf "%s-postgresql" $release) "namespace" $namespace "type" "Opaque" "labels" $labels "fixed" dict "keys" (list $entry)) -}}
{{- end -}}

{{- /* The superuser of the CloudNativePG cluster (postgresOperator.cnpg). */ -}}
{{- $cnpg := .Values.postgresOperator.cnpg -}}
{{- if include "oneuptime.cnpg.on" . -}}
{{- $entry := dict "key" "password" "setting" "postgresOperator.cnpg.postgresPassword" -}}
{{- if $cnpg.postgresPassword -}}
{{- $_ := set $entry "value" (toString $cnpg.postgresPassword) -}}
{{- end -}}
{{- $labels := dict "app" (printf "%s-postgresql" $release) "app.kubernetes.io/part-of" "oneuptime" "app.kubernetes.io/managed-by" "Helm" "app.kubernetes.io/component" "postgresql" "appname" "oneuptime" "cnpg.io/reload" "true" -}}
{{- $secrets = append $secrets (dict "name" (printf "%s-postgresql-cnpg-superuser" $release) "namespace" $namespace "type" "kubernetes.io/basic-auth" "labels" $labels "fixed" (dict "username" "postgres") "keys" (list $entry)) -}}
{{- end -}}

{{- /* The built-in ClickHouse's password. */ -}}
{{- $altinity := .Values.clickhouseOperator.altinity -}}
{{- if and (include "oneuptime.clickhouse.standalone" .) (not .Values.clickhouse.auth.existingSecret.name) -}}
{{- $entry := dict "key" "admin-password" "setting" "clickhouse.auth.password" -}}
{{- if .Values.clickhouse.auth.password -}}
{{- $_ := set $entry "value" (toString .Values.clickhouse.auth.password) -}}
{{- end -}}
{{- /* Named as oneuptime.appNameLabel names it. */ -}}
{{- $appName := ternary $release "clickhouse" (eq ((.Values.enterpriseMarketplace).provider | default "") "google-cloud") -}}
{{- $labels := dict "app.kubernetes.io/name" $appName "app.kubernetes.io/instance" $release "app.kubernetes.io/component" "clickhouse" "app.kubernetes.io/part-of" "clickhouse" "app.kubernetes.io/managed-by" .Release.Service -}}
{{- $secrets = append $secrets (dict "name" (printf "%s-clickhouse" $release) "namespace" $namespace "type" "Opaque" "labels" $labels "fixed" dict "keys" (list $entry)) -}}
{{- end -}}

{{- /* The ClickHouse installation the Altinity operator runs. */ -}}
{{- if include "oneuptime.altinity.on" . -}}
{{- $entry := dict "key" "admin-password" "setting" "clickhouseOperator.altinity.auth.password" -}}
{{- if ($altinity.auth).password -}}
{{- $_ := set $entry "value" (toString $altinity.auth.password) -}}
{{- end -}}
{{- $labels := dict "app.kubernetes.io/name" "clickhouse" "app.kubernetes.io/instance" $release "app.kubernetes.io/component" "clickhouse" "app.kubernetes.io/part-of" "oneuptime" "app.kubernetes.io/managed-by" .Release.Service -}}
{{- $secrets = append $secrets (dict "name" (printf "%s-clickhouse-altinity" $release) "namespace" $namespace "type" "Opaque" "labels" $labels "fixed" dict "keys" (list $entry)) -}}
{{- end -}}

{{- /* The Altinity operator's own user, when the release installs the operator. */ -}}
{{- if include "oneuptime.altinity.operatorInstalled" . -}}
{{- /*
  The operator reads its own user's credentials when it starts and gives them
  to every installation it reconciles, so the Secret it reads them from is
  rendered here, under the name it reads (secret.create stays false), with a
  password of the installation's own. See NOTES.txt for one that still holds
  the password the operator's chart ships.
*/ -}}
{{- $operatorSecret := ((index .Values "altinity-clickhouse-operator") | default dict).secret | default dict -}}
{{- if not $operatorSecret.create -}}
{{- $entry := dict "key" "password" "setting" "altinity-clickhouse-operator.secret.password" -}}
{{- if $operatorSecret.password -}}
{{- $_ := set $entry "value" (toString $operatorSecret.password) -}}
{{- end -}}
{{- $labels := dict "app.kubernetes.io/name" "altinity-clickhouse-operator" "app.kubernetes.io/instance" $release "app.kubernetes.io/component" "clickhouse-operator" "app.kubernetes.io/part-of" "oneuptime" "app.kubernetes.io/managed-by" .Release.Service -}}
{{- $secrets = append $secrets (dict "name" (include "oneuptime.altinityOperator.fullname" .) "namespace" (include "oneuptime.altinityOperator.namespace" .) "type" "Opaque" "labels" $labels "fixed" (dict "username" ($operatorSecret.username | default "clickhouse_operator")) "keys" (list $entry)) -}}
{{- end -}}
{{- end -}}
{{- toYaml (dict "secrets" $secrets) -}}
{{- end -}}


{{/*
The release's keys that the values set, as JSON by their key in
<release>-secrets, each trimmed as oneuptime.envValue trims it:

  {"oneuptime-secret": "...", "encryption-secret": "...", "register-probe-key": "...",
   "global-runner-key": "...", "probe-<name>": "..."}

oneuptime.generatedSecrets writes them into <release>-secrets, under the same
conditions, and every pod reads them from there by secretKeyRef, as it reads a
generated key, so that no pod spec holds one (#12865). Each wins over a Secret
of the user's, as it always did. Takes Values; any context that has it will do.
*/}}
{{- define "oneuptime.releaseKeys.inline" -}}
{{- $inline := dict -}}
{{- range $setting := list (list "oneuptimeSecret" "oneuptime-secret") (list "registerProbeKey" "register-probe-key") (list "encryptionSecret" "encryption-secret") -}}
{{- $value := index $.Values (index $setting 0) -}}
{{- if $value -}}
{{- $_ := set $inline (index $setting 1) (toString $value | trim) -}}
{{- end -}}
{{- end -}}
{{- range $name, $probe := $.Values.probes -}}
{{- $probe = $probe | default dict -}}
{{- if $probe.key -}}
{{- $_ := set $inline (printf "probe-%s" $name) (toString $probe.key | trim) -}}
{{- end -}}
{{- end -}}
{{- $globalRunner := $.Values.globalRunner | default dict -}}
{{- if and $globalRunner.enabled $globalRunner.key -}}
{{- $_ := set $inline "global-runner-key" (toString $globalRunner.key | trim) -}}
{{- end -}}
{{- toJson $inline -}}
{{- end -}}

{{/*
The Secret a pod reads a key of oneuptime.releaseKeys.inline from:
<release>-secrets, or ReleaseKeysSecret when the context gives one. The
migrate Job of an upgrade with migrate.hook gives <release>-migrate-keys
(templates/migrate-job.yaml): as a pre-upgrade hook, it runs before Helm
writes the keys this upgrade sets into <release>-secrets.
*/}}
{{- define "oneuptime.releaseKeys.secretName" -}}
{{- .ReleaseKeysSecret | default (printf "%s-secrets" .Release.Name) -}}
{{- end -}}

{{/*
An env entry whose value changes with the keys of oneuptime.releaseKeys.inline
that a pod reads (Keys, by their key in <release>-secrets): Kubernetes does
not restart a pod when a Secret its environment reads changes, so this changes
the pod template instead, and the pods restart with the new key, as they did
while it was in the spec. Renders nothing when the values set none of them.
Not for a Job or CronJob, whose next pod reads the Secret as it is then.

  {{- with include "oneuptime.releaseKeys.revisionEnv" (dict "Values" $.Values "Keys" (list "oneuptime-secret")) }}
  {{- . | trim | nindent 12 }}
  {{- end }}
*/}}
{{- define "oneuptime.releaseKeys.revisionEnv" -}}
{{- $inline := include "oneuptime.releaseKeys.inline" . | fromJson -}}
{{- $read := dict -}}
{{- range $key := .Keys -}}
{{- if hasKey $inline $key -}}
{{- $_ := set $read $key (index $inline $key) -}}
{{- end -}}
{{- end -}}
{{- if $read }}
- name: ONEUPTIME_SECRETS_REVISION
  value: {{ toJson $read | sha256sum | quote }}
{{- end -}}
{{- end -}}


{{/*
The copy of a generated key the cluster already holds, for a key the values do
not set: the one its own Secret holds, else the one its fallback Secret holds.
As YAML, `from: <the Secret it is in>` and `data: <its base64>`, or nothing
when neither holds one.

  {{- $kept := include "oneuptime.keptSecretValue" (dict "Entry" $entry "Kept" $keptData "Secret" $secret.name "Namespace" $secret.namespace) | fromYaml }}

Kept is the .data of the key's own Secret as `lookup` read it, an empty dict
when there is none: on a first install, and always under `helm template`,
which cannot read the cluster.
*/}}
{{- define "oneuptime.keptSecretValue" -}}
{{- $entry := .Entry -}}
{{- $data := index .Kept $entry.key -}}
{{- $from := .Secret -}}
{{- if and (not $data) $entry.fallback -}}
{{- $data = index (((lookup "v1" "Secret" .Namespace $entry.fallback.secret).data) | default dict) $entry.fallback.key -}}
{{- $from = $entry.fallback.secret -}}
{{- end -}}
{{- if $data -}}
{{- toYaml (dict "from" $from "data" $data) -}}
{{- end -}}
{{- end -}}

{{/*
The value a generated key gets when the values do not set it: the kept copy
(oneuptime.keptSecretValue), else a new random one. A quoted YAML string, for
a stringData line, takes the same arguments:

  {{ $entry.key }}: {{ include "oneuptime.generatedSecretValue" (dict "Entry" $entry "Kept" $keptData "Secret" $secret.name "Namespace" $secret.namespace) }}

A kept value is carried over exactly, and quoted, so one that YAML would read
as something else (': ', ' #', a leading '*') stays what it is.
*/}}
{{- define "oneuptime.generatedSecretValue" -}}
{{- $kept := include "oneuptime.keptSecretValue" . | fromYaml -}}
{{- if $kept.data -}}
{{- $kept.data | b64dec | quote -}}
{{- else -}}
{{- randAlphaNum 32 | quote -}}
{{- end -}}
{{- end -}}

{{/*
The Secrets an install took a kept key or password from: what `helm
uninstall` left of an earlier install under the same name, in the same
namespace (#12852). As YAML, `secrets:` a list of {name, namespace}. Empty on
an upgrade, which keeps its keys as a matter of course, and under `helm
template`, where lookup reads nothing. NOTES.txt names them.
*/}}
{{- define "oneuptime.reusedSecrets" -}}
{{- $reused := list -}}
{{- if .Release.IsInstall -}}
{{- range $secret := (include "oneuptime.generatedSecrets" . | fromYaml).secrets -}}
{{- $keptData := ((lookup "v1" "Secret" $secret.namespace $secret.name).data) | default dict -}}
{{- range $entry := $secret.keys -}}
{{- if not (hasKey $entry "value") -}}
{{- $kept := include "oneuptime.keptSecretValue" (dict "Entry" $entry "Kept" $keptData "Secret" $secret.name "Namespace" $secret.namespace) | fromYaml -}}
{{- $found := dict "name" ($kept.from | default "") "namespace" $secret.namespace -}}
{{- if and $kept.from (not (has $found $reused)) -}}
{{- $reused = append $reused $found -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toYaml (dict "secrets" $reused) -}}
{{- end -}}

{{/*
"true" when the generated Secrets are made in the cluster, by the hook Job of
templates/secrets-generate-job.yaml, instead of rendered into the manifests:
with secrets.generateInCluster, or gitops: argocd. Empty otherwise.
*/}}
{{- define "oneuptime.secrets.generateInCluster" -}}
{{- if or ((.Values.secrets | default dict).generateInCluster) (eq (toString (.Values.gitops | default "")) "argocd") -}}
true
{{- end -}}
{{- end -}}
