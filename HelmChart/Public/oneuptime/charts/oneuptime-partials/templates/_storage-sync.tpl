{{/*
What the database-layout guard says when an upgrade would move an install
between the built-in database StatefulSets and the operator-managed databases
without its data, or finish or back out of a database move onto an incomplete
or stale database, as YAML: cnpgOn, cnpgOff, cnpgMoveBack, cnpgMoveCopying,
cnpgMoveAbandoned, altinityOn, altinityOff and altinityMoveBack. Said at render
time by templates/database-layout-guard.yaml, where `lookup` reads the cluster
(helm install, helm upgrade), and in the cluster by the storage-sync hook
(templates/storage-sync-job.yaml) under gitops: argocd, where it cannot
(#12861, #13035). One wording for both.
*/}}
{{- define "oneuptime.databaseLayout.messages" -}}
{{- $release := .Release.Name -}}
{{- $namespace := .Release.Namespace -}}
{{- $override := "Once the data is moved, or to start with an empty database on purpose, set allowDatabaseLayoutChange: true for that one upgrade." -}}
cnpgOn: {{ printf "postgresOperator.cnpg.enabled is true, but this install's Postgres data is in the built-in StatefulSet %s-postgresql, and no CloudNativePG cluster holds it yet. This upgrade would start an empty database and point OneUptime at it. To move the data, set postgresOperator.cnpg.migrateFrom: standalone as well: HelmChart/Docs/MigratePostgresStandaloneToOperator.md. %s" $release $override | toJson }}
cnpgOff: {{ printf "%s, but this install's Postgres data is in the CloudNativePG cluster %s-postgresql-cnpg. This upgrade would point OneUptime at the built-in Postgres StatefulSet instead, which does not have it. Set postgresOperator.cnpg.enabled: true again, or copy the data to the built-in Postgres first. %s" (include "oneuptime.databaseLayoutGuard.off" (dict "Values" .Values "Key" "postgresOperator.cnpg.enabled" "Enabled" .Values.postgresOperator.cnpg.enabled)) $release $override | toJson }}
cnpgMoveBack: {{ printf "postgresOperator.cnpg.migrateStep is empty, but the cutover already copied this install's Postgres data into the CloudNativePG cluster %s-postgresql-cnpg, and OneUptime may have written there since. This upgrade would point OneUptime back at the built-in PostgreSQL, which misses all of that. Keep migrateStep: cutover, or remove migrateFrom as well to finish the move. To go back anyway, set allowDatabaseLayoutChange: true for that one upgrade." $release | toJson }}
cnpgMoveCopying: {{ printf "postgresOperator.cnpg.migrateFrom is empty, but the copy of this install's Postgres data into the CloudNativePG cluster %s-postgresql-cnpg did not finish, so it may miss some of it. Set postgresOperator.cnpg.migrateFrom: standalone and migrateStep: cutover again to finish the copy, then remove them. %s" $release $override | toJson }}
cnpgMoveAbandoned: {{ printf "postgresOperator.cnpg.migrateFrom is empty, but OneUptime went back to the built-in PostgreSQL after its data was copied into the CloudNativePG cluster %s-postgresql-cnpg, so that cluster misses what OneUptime wrote since. Move the data again: delete that cluster once nothing in it is needed (kubectl delete cluster %s-postgresql-cnpg -n %s), then set postgresOperator.cnpg.migrateFrom: standalone. %s" $release $release $namespace $override | toJson }}
altinityOn: {{ printf "clickhouseOperator.altinity.enabled is true, but this install's telemetry is in the built-in ClickHouse StatefulSet %s-clickhouse-shard0, and no ClickHouseInstallation holds it yet. This upgrade would start an empty ClickHouse and point OneUptime at it: logs, traces and metrics would be gone from view. To switch with the telemetry kept, set clickhouseOperator.altinity.migrateFrom: standalone as well: HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md. %s" $release $override | toJson }}
altinityOff: {{ printf "%s, but this install's telemetry is in the ClickHouseInstallation %s-clickhouse-altinity. This upgrade would point OneUptime at the built-in ClickHouse StatefulSet instead, which does not have it. Set clickhouseOperator.altinity.enabled: true again, or copy the data to the built-in ClickHouse first. %s" (include "oneuptime.databaseLayoutGuard.off" (dict "Values" .Values "Key" "clickhouseOperator.altinity.enabled" "Enabled" .Values.clickhouseOperator.altinity.enabled)) $release $override | toJson }}
altinityMoveBack: {{ printf "clickhouseOperator.altinity.migrateStep is empty, but the cutover already switched OneUptime to the ClickHouseInstallation %s-clickhouse-altinity, and it has written telemetry there since. This upgrade would point OneUptime back at the built-in ClickHouse, which misses all of that. Keep migrateStep: cutover, or remove migrateFrom as well to finish the switch. To go back anyway, set allowDatabaseLayoutChange: true for that one upgrade." $release | toJson }}
{{- end -}}

{{/*
What the storage-sync hook keeps in step with the values, as YAML:

statefulSets: the StatefulSets of the built-in Postgres, ClickHouse and
Valkey, ClickHouse Keeper's and vLLM's (#13033) that this render applies,
with the data volume template ("data") it gives each. Read from the rendered
manifests themselves, so the hook compares
the live StatefulSet with exactly what the sync applies: under Argo CD the
size and storage class the values ask for (lookup returns nothing), under
helm the live ones the templates keep. Each holds
  name             the StatefulSet
  volume           whether its template has a data volume (Valkey's and
                   vLLM's only with persistence on)
  size             the volume's size
  storageClassSet  whether the template names a storage class, and
  storageClass     which ("" for none or the empty class)
  labels           the volume's labels as JSON, "" for none
  accessModes      its access modes as JSON, "" for none

volumes: the claims that grow, of oneuptime.persistence.volumes', the ones
templates/storage-grow.yaml grows under helm. Each holds
  claim     the claim: data-<StatefulSet>-<ordinal>, for each pod the
            StatefulSet runs (one for the databases, each replica's for
            ClickHouse Keeper and vLLM)
  desired   the size the values ask for
  sizeKey   the setting that sizes it
  explicit  whether that size is set explicitly: a scale profile's size alone
            grows no volume that exists (oneuptime.persistence.state)
  instead   what else to do when its storage class cannot grow it: the doc
            that moves its volume's data, or empty
            (oneuptime.persistence.volumes)

Usage: include "oneuptime.storageSync.plan" . | fromYaml
*/}}
{{- define "oneuptime.storageSync.plan" -}}
{{- $statefulSets := list -}}
{{- range $file := list "postgresql-statefulset.yaml" "clickhouse-statefulset.yaml" "valkey-statefulset.yaml" "clickhouse-keeper.yaml" "vllm.yaml" -}}
{{- range $document := splitList "\n---" (include (print $.Template.BasePath "/" $file) $) -}}
{{- $object := fromYaml $document -}}
{{- if and $object (eq (toString $object.kind) "StatefulSet") -}}
{{- $template := dict -}}
{{- range (($object.spec | default dict).volumeClaimTemplates | default list) -}}
{{- if eq (toString (.metadata | default dict).name) "data" -}}
{{- $template = . -}}
{{- end -}}
{{- end -}}
{{- $spec := $template.spec | default dict -}}
{{- $labels := ($template.metadata | default dict).labels -}}
{{- $statefulSets = append $statefulSets (dict
  "name" (toString $object.metadata.name)
  "volume" (not (empty $template))
  "size" (toString ((($spec.resources | default dict).requests | default dict).storage | default ""))
  "storageClassSet" (hasKey $spec "storageClassName")
  "storageClass" (toString ($spec.storageClassName | default ""))
  "labels" (ternary (toJson $labels) "" (not (empty $labels)))
  "accessModes" (ternary (toJson $spec.accessModes) "" (not (empty $spec.accessModes)))) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $volumes := list -}}
{{- range $volume := ((include "oneuptime.persistence.volumes" . | fromYaml).volumes) -}}
{{- $state := include "oneuptime.persistence.state" (dict "Root" $ "Service" $volume.service) | fromYaml -}}
{{- range $ordinal := until (int ($volume.replicas | default 1)) -}}
{{- $volumes = append $volumes (dict
  "claim" (printf "data-%s-%d" $volume.statefulSet $ordinal)
  "desired" (toString $state.desired)
  "sizeKey" $volume.sizeKey
  "explicit" (ne (toString $volume.configured) (toString $volume.stockDefault))
  "instead" (toString ($volume.instead | default ""))) -}}
{{- end -}}
{{- end -}}
{{- toYaml (dict "statefulSets" $statefulSets "volumes" $volumes) -}}
{{- end -}}

{{/*
A word for a bash script, in single quotes: the text as it is, whatever it
holds.
*/}}
{{- define "oneuptime.shellWord" -}}
{{- printf "'%s'" (replace "'" "'\"'\"'" (toString .)) -}}
{{- end -}}
