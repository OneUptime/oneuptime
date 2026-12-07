{{/*
Refuses a CloudNativePG cluster whose synchronous replication no commit could
satisfy (#12872): postgresOperator.cnpg.synchronousReplicas at or above the
cluster's instances, counted after the scale profile
(oneuptime.cnpg.instances). Every commit would wait for more standbys than the
cluster has, so PostgreSQL would take no writes, or CloudNativePG would refuse
the Cluster when it is applied, long after the chart could say why. Renders
nothing. Tested in tests/cnpg-synchronous-replicas_test.yaml.
*/}}
{{- define "oneuptime.cnpg.validateSynchronous" -}}
{{- $cnpg := .Values.postgresOperator.cnpg -}}
{{- if include "oneuptime.cnpg.on" . -}}
{{- $sync := int (default 0 $cnpg.synchronousReplicas) -}}
{{- $instances := int (include "oneuptime.cnpg.instances" .) -}}
{{- if and (gt $sync 0) (ge $sync $instances) -}}
{{- fail (printf "postgresOperator.cnpg.synchronousReplicas is %d, but %s: the cluster has %d standby(s), and every commit would wait for %d, so PostgreSQL would take no writes. Set postgresOperator.cnpg.instances to %d (synchronousReplicas + 2, so writes go on while one standby restarts), or lower synchronousReplicas." $sync (include "oneuptime.cnpg.instancesSaid" .) (sub $instances 1) $sync (add $sync 2)) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The PostgreSQL major version an image's tag names, "17" for
ghcr.io/cloudnative-pg/postgresql:17.2-bookworm, or "" when the tag names
none (latest, a digest, no tag).
*/}}
{{- define "oneuptime.postgres.imageMajor" -}}
{{- $reference := toString . -}}
{{- if not (contains "@" $reference) -}}
{{- $tag := regexFind `:[^:/]+$` $reference | trimPrefix ":" -}}
{{- regexFind `^[0-9]+` $tag -}}
{{- end -}}
{{- end -}}

{{/*
Refuses a CloudNativePG cluster image of an older PostgreSQL major version
than the cluster runs (#13040): PostgreSQL does not start on data a newer
major version made. Until 18.1.0 the chart ran
ghcr.io/cloudnative-pg/postgresql:latest, so a cluster that began then holds
the data of the PostgreSQL that was newest at the time, and 18.1.0's :17
asked it to run an older one. The version the cluster runs is
status.pgDataImageInfo.majorVersion (CloudNativePG 1.26 and later), else the
one its imageName names. A newer image is let through: CloudNativePG upgrades
the data itself. Against a real cluster only, where lookup finds the cluster.
Renders nothing. Tested in tests/cnpg-image-version_test.yaml.
*/}}
{{- define "oneuptime.cnpg.validateImage" -}}
{{- if include "oneuptime.cnpg.on" . -}}
{{- $live := include "oneuptime.cnpg.liveCluster" . | fromYaml -}}
{{- if $live -}}
{{- $running := toString (default "" ((($live).status).pgDataImageInfo).majorVersion) -}}
{{- if not (regexMatch `^[0-9]+$` $running) -}}
{{- $running = include "oneuptime.postgres.imageMajor" (default "" (($live).spec).imageName) -}}
{{- end -}}
{{- $imageName := .Values.postgresOperator.cnpg.imageName | default "ghcr.io/cloudnative-pg/postgresql:17" -}}
{{- $wanted := include "oneuptime.postgres.imageMajor" $imageName -}}
{{- if and $running $wanted (lt (atoi $wanted) (atoi $running)) -}}
{{- fail (printf "postgresOperator.cnpg.imageName is %s, PostgreSQL %s, but the CloudNativePG cluster %s-postgresql-cnpg runs PostgreSQL %s, whose data PostgreSQL %s cannot start on. Keep the version the cluster runs: set postgresOperator.cnpg.imageName to ghcr.io/cloudnative-pg/postgresql:%s (or your registry's copy of it) and run helm upgrade again. Nothing was changed. An install that ran :latest before OneUptime 18.1.0 keeps the version it began with: https://oneuptime.com/docs/installation/upgrading#postgresql-on-helm-before-1810" $imageName $wanted .Release.Name $running $wanted $running) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
postgresOperator.cnpg.instances as a message says it: "postgresOperator.cnpg.instances
is 3", or, when the scale profile or highAvailability set it,
"postgresOperator.cnpg.instances is 1, which scale: medium makes 3".
*/}}
{{- define "oneuptime.cnpg.instancesSaid" -}}
{{- $configured := int (.Values.postgresOperator.cnpg.instances | default 1) -}}
{{- $instances := int (include "oneuptime.cnpg.instances" .) -}}
{{- if eq $configured $instances -}}
postgresOperator.cnpg.instances is {{ $instances }}
{{- else -}}
{{- $by := list -}}
{{- if include "oneuptime.scale" . -}}
{{- $by = append $by (printf "scale: %s" (include "oneuptime.scale" .)) -}}
{{- end -}}
{{- if .Values.highAvailability -}}
{{- $by = append $by "highAvailability" -}}
{{- end -}}
postgresOperator.cnpg.instances is {{ $configured }}, which {{ join " and " $by }} {{ ternary "makes" "make" (eq (len $by) 1) }} {{ $instances }}
{{- end -}}
{{- end -}}

{{/*
Which layout each database runs in, while an install moves its data from a
built-in StatefulSet onto an operator (#12854). Each returns "true" or
nothing, so `if include ...` reads it.

  oneuptime.cnpg.on           the chart runs PostgreSQL with CloudNativePG for
                              this install (postgresOperator.cnpg.enabled, or,
                              with that unset, highAvailability on a new
                              install, oneuptime.highAvailability.auto), and
                              keeps the cluster's superuser Secret;
  oneuptime.cnpg.moving       ...and the data is still being moved there from
                              the built-in StatefulSet
                              (postgresOperator.cnpg.migrateFrom: standalone);
  oneuptime.cnpg.cutover      ...in the upgrade that copies it and switches
                              OneUptime over (migrateStep: cutover), and every
                              one after it while those two stay set;
  oneuptime.postgres.standalone  the built-in StatefulSet, its Services and
                              ConfigMaps are rendered: without the operator,
                              and while the data moves, as the copy's source;
  oneuptime.postgres.onCnpg   OneUptime connects to the CloudNativePG cluster;
  oneuptime.cnpg.clusterRendered  the release holds the Cluster object. While
                              the data moves, the cutover's hook creates it
                              (Helm refuses to update an object that a
                              pre-upgrade hook created in the same upgrade), so
                              the release takes it over in the next upgrade,
                              which finds it (lookup).

The same for ClickHouse and the Altinity operator: oneuptime.altinity.on,
oneuptime.altinity.moving, oneuptime.altinity.cutover,
oneuptime.clickhouse.standalone, oneuptime.clickhouse.onAltinity and
oneuptime.altinity.installationRendered. The step is chosen by values, never
by what lookup finds, so `helm template` (Argo CD) renders the same step.
Tested in tests/database-move-postgres_test.yaml,
tests/database-move-clickhouse_test.yaml and tests/high-availability_test.yaml.
*/}}
{{- define "oneuptime.cnpg.on" -}}
{{- $cnpg := .Values.postgresOperator.cnpg -}}
{{- if not (kindIs "invalid" $cnpg.enabled) -}}
{{- if $cnpg.enabled -}}true{{- end -}}
{{- else if and .Values.highAvailability .Values.postgresql.enabled -}}
{{- if or (eq (toString (default "" $cnpg.migrateFrom)) "standalone") (include "oneuptime.highAvailability.auto" . | fromYaml).postgres -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Whether the release installs the bundled Altinity operator itself, as the
`condition:` of its dependency in Chart.yaml decides it: the operator value
when it is set, else highAvailability. It can run with no ClickHouse of its
own on it: under highAvailability for an install whose data stays in the
built-in StatefulSet. The operator's credentials Secret (secrets.yaml) and its
note (NOTES.txt) go with it.
*/}}
{{- define "oneuptime.altinity.operatorInstalled" -}}
{{- $enabled := .Values.clickhouseOperator.altinity.enabled -}}
{{- if ternary .Values.highAvailability $enabled (kindIs "invalid" $enabled) -}}true{{- end -}}
{{- end -}}

{{/*
highAvailability (#12912) for a database whose operator value
(postgresOperator.cnpg.enabled, clickhouseOperator.altinity.enabled) is left
unset, and that the chart runs itself (postgresql.enabled, clickhouse.enabled):
YAML with "postgres" and "clickhouse", each true when the operator runs it,
"queue", true when the queue Valkey (valkey.queue) runs, and "live", true
when the chart is rendered against a cluster.

  - `helm install`: on, unless the built-in database's volume is there
    already (left by an earlier install of the same name, whose data the
    built-in StatefulSet would pick up again);
  - an upgrade: on while the operator's database runs (the Service its
    operator makes for it, or the chart's Secret of it with no built-in
    StatefulSet beside it), and off otherwise: an install whose data is in
    the built-in StatefulSet keeps it there (NOTES says how to move it, and
    with migrateFrom set, oneuptime.cnpg.on and oneuptime.altinity.on say on).
    The queue Valkey likewise: kept once it runs, and otherwise added to a
    running install only by valkey.queue.enabled, as under a scale profile;
  - under `helm template` nothing can be looked at, so both databases are
    off, and oneuptime.databaseMove.validate asks for the operator values
    instead; the queue Valkey comes with a new install, as `helm template`
    renders one.

Only core objects are looked up, so env.runtime, which has no Capabilities,
can ask. Every workload asks, and each lookup is a request to the API server,
so the answer is kept in .Values for the rest of the render.
*/}}
{{- define "oneuptime.highAvailability.auto" -}}
{{- $memo := "oneuptimeHighAvailabilityAuto" -}}
{{- if not (hasKey .Values $memo) -}}
{{- $release := .Release.Name -}}
{{- $namespace := .Release.Namespace -}}
{{- $answer := dict "postgres" false "clickhouse" false "queue" .Release.IsInstall "live" false -}}
{{- if include "oneuptime.databaseMove.liveCluster" . -}}
{{- $_ := set $answer "live" true -}}
{{- if .Release.IsInstall -}}
{{- $_ := set $answer "postgres" (empty (lookup "v1" "PersistentVolumeClaim" $namespace (printf "data-%s-postgresql-0" $release))) -}}
{{- $_ := set $answer "clickhouse" (empty (lookup "v1" "PersistentVolumeClaim" $namespace (printf "data-%s-clickhouse-shard0-0" $release))) -}}
{{- else -}}
{{- if lookup "v1" "Service" $namespace (printf "%s-postgresql-cnpg-rw" $release) -}}
{{- $_ := set $answer "postgres" true -}}
{{- else if and (lookup "v1" "Secret" $namespace (printf "%s-postgresql-cnpg-superuser" $release)) (not (lookup "apps/v1" "StatefulSet" $namespace (printf "%s-postgresql" $release))) -}}
{{- $_ := set $answer "postgres" true -}}
{{- end -}}
{{- if lookup "v1" "Service" $namespace (printf "%s-clickhouse-altinity" $release) -}}
{{- $_ := set $answer "clickhouse" true -}}
{{- else if and (lookup "v1" "Secret" $namespace (printf "%s-clickhouse-altinity" $release)) (not (lookup "apps/v1" "StatefulSet" $namespace (printf "%s-clickhouse-shard0" $release))) -}}
{{- $_ := set $answer "clickhouse" true -}}
{{- end -}}
{{- if lookup "apps/v1" "StatefulSet" $namespace (printf "%s-valkey-queue" $release) -}}
{{- $_ := set $answer "queue" true -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $_ := set .Values $memo $answer -}}
{{- end -}}
{{- toYaml (index .Values $memo) -}}
{{- end -}}

{{/*
What turned an operator off, for database-layout-guard.yaml to say: its
value (Key) set false, or left unset with highAvailability off.
Usage: include "oneuptime.databaseLayoutGuard.off" (dict "Values" .Values "Key" "postgresOperator.cnpg.enabled" "Enabled" .Values.postgresOperator.cnpg.enabled)
*/}}
{{- define "oneuptime.databaseLayoutGuard.off" -}}
{{- if not (kindIs "invalid" .Enabled) -}}
{{ .Key }} is false
{{- else if .Values.highAvailability -}}
{{ .Key }} is not set
{{- else -}}
{{ .Key }} is not set and highAvailability is off
{{- end -}}
{{- end -}}

{{- define "oneuptime.cnpg.moving" -}}
{{- if and (include "oneuptime.cnpg.on" .) (eq (toString (default "" .Values.postgresOperator.cnpg.migrateFrom)) "standalone") -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.cnpg.cutover" -}}
{{- if and (include "oneuptime.cnpg.moving" .) (eq (toString (default "" .Values.postgresOperator.cnpg.migrateStep)) "cutover") -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.postgres.standalone" -}}
{{- if and .Values.postgresql.enabled (or (not (include "oneuptime.cnpg.on" .)) (include "oneuptime.cnpg.moving" .)) -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.postgres.onCnpg" -}}
{{- if and (include "oneuptime.cnpg.on" .) (or (not (include "oneuptime.cnpg.moving" .)) (include "oneuptime.cnpg.cutover" .)) -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.cnpg.clusterRendered" -}}
{{- if include "oneuptime.cnpg.on" . -}}
{{- if not (include "oneuptime.cnpg.moving" .) -}}
true
{{- else if and (include "oneuptime.cnpg.cutover" .) (include "oneuptime.cnpg.liveCluster" . | fromYaml) -}}
true
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The CloudNativePG cluster as the API server has it, as YAML ({} when there is
none, the API is not served, or under `helm template`), and the state a move
left on it (its oneuptime.com/move-state annotation): "" with no cluster,
"none" on a cluster no move made, else copying, done or abandoned.
*/}}
{{- define "oneuptime.cnpg.liveCluster" -}}
{{- if .Capabilities.APIVersions.Has "postgresql.cnpg.io/v1" -}}
{{- toYaml (lookup "postgresql.cnpg.io/v1" "Cluster" .Release.Namespace (printf "%s-postgresql-cnpg" .Release.Name)) -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.cnpg.moveState" -}}
{{- $live := include "oneuptime.cnpg.liveCluster" . | fromYaml -}}
{{- if $live -}}
{{- index ((($live).metadata).annotations | default dict) "oneuptime.com/move-state" | default "none" -}}
{{- end -}}
{{- end -}}

{{/*
The volume-snapshot backup the CloudNativePG cluster starts from
(postgresOperator.cnpg.recovery, #12905), as YAML: key (backupName or
volumeSnapshotName), name, and kind (Backup or VolumeSnapshot), or nothing
when neither is set. The cluster's bootstrap.recovery restores it
(postgresql-cnpg-cluster.yaml). CloudNativePG reads a cluster's bootstrap
only when it creates the cluster, so this brings nothing back into a cluster
that exists: HelmChart/Docs/Postgres.md ("Restore the CloudNativePG cluster
from a volume snapshot") deletes it first.
*/}}
{{- define "oneuptime.cnpg.recovery" -}}
{{- $recovery := .Values.postgresOperator.cnpg.recovery | default dict -}}
{{- $backupName := toString (default "" $recovery.backupName) -}}
{{- $snapshotName := toString (default "" $recovery.volumeSnapshotName) -}}
{{- if $backupName -}}
key: backupName
name: {{ $backupName | quote }}
kind: Backup
{{- else if $snapshotName -}}
key: volumeSnapshotName
name: {{ $snapshotName | quote }}
kind: VolumeSnapshot
{{- end -}}
{{- end -}}

{{/*
Refuses postgresOperator.cnpg.recovery values that would restore nothing,
with what to do instead. Renders nothing. Against a real cluster it also
looks at what is there: a cluster that exists (CloudNativePG restores only
into a cluster it creates, so the upgrade would look like a restore and
change nothing; let through when that cluster was created from the same
snapshot, so the value can stay after the restore), one still being
deleted, the volumes of a deleted one (the new cluster would collide with
them), and a Backup or VolumeSnapshot that is missing or not ready
(CloudNativePG would wait for it, with no pods and no error). Under `helm
template` only the values are checked. Tested in tests/cnpg-recovery_test.yaml.
*/}}
{{- define "oneuptime.cnpg.validateRecovery" -}}
{{- $cnpg := .Values.postgresOperator.cnpg -}}
{{- $recoveryValues := $cnpg.recovery | default dict -}}
{{- $recovery := include "oneuptime.cnpg.recovery" . | fromYaml -}}
{{- if $recovery -}}
{{- $key := printf "postgresOperator.cnpg.recovery.%s" $recovery.key -}}
{{- $name := $recovery.name -}}
{{- $cluster := printf "%s-postgresql-cnpg" .Release.Name -}}
{{- $namespace := .Release.Namespace -}}
{{- $howto := "HelmChart/Docs/Postgres.md (\"Restore the CloudNativePG cluster from a volume snapshot\")" -}}
{{- if and $recoveryValues.backupName $recoveryValues.volumeSnapshotName -}}
{{- fail (printf "postgresOperator.cnpg.recovery sets both backupName (%s) and volumeSnapshotName (%s), but the cluster starts from one snapshot. Keep one of them." $recoveryValues.backupName $recoveryValues.volumeSnapshotName) -}}
{{- end -}}
{{- if not (include "oneuptime.cnpg.on" .) -}}
{{- fail (printf "%s is set, but postgresOperator.cnpg.enabled is not: recovery starts the CloudNativePG cluster from one of its volume snapshots, and OneUptime's PostgreSQL is not on CloudNativePG. Set postgresOperator.cnpg.enabled: true as well, or remove recovery. The built-in PostgreSQL is restored from a pg_dump instead: HelmChart/Docs/Postgres.md (\"Restore the built-in PostgreSQL from a dump\")." $key) -}}
{{- end -}}
{{- if $cnpg.migrateFrom -}}
{{- fail (printf "%s is set, but so is postgresOperator.cnpg.migrateFrom, which fills the CloudNativePG cluster with the built-in PostgreSQL's data instead. Finish the move or go back from it first, then restore." $key) -}}
{{- end -}}
{{- if not (regexMatch "^[a-z0-9]([-a-z0-9]*[a-z0-9])?(\\.[a-z0-9]([-a-z0-9]*[a-z0-9])?)*$" $name) -}}
{{- fail (printf "%s is %q, which is no Kubernetes object name: lower-case letters, digits, - and ., as kubectl get %s lists them." $key $name (ternary "backups" "volumesnapshots" (eq $recovery.kind "Backup"))) -}}
{{- end -}}
{{- $live := include "oneuptime.cnpg.liveCluster" . | fromYaml -}}
{{- if $live -}}
{{- if (($live).metadata).deletionTimestamp -}}
{{- fail (printf "%s is %s, but the CloudNativePG cluster %s is still being deleted, and the cluster this upgrade creates would take its place too early. Wait until kubectl get cluster %s --namespace %s says it is not found, then run this upgrade again." $key $name $cluster $cluster $namespace) -}}
{{- end -}}
{{- $liveRecovery := ((($live).spec).bootstrap).recovery | default dict -}}
{{- $liveName := ternary (($liveRecovery.backup).name) ((($liveRecovery.volumeSnapshots).storage).name) (eq $recovery.kind "Backup") -}}
{{- if ne (toString (default "" $liveName)) $name -}}
{{- fail (printf "%s is %s, but the CloudNativePG cluster %s exists, and CloudNativePG restores a snapshot only into a cluster it creates: this upgrade would restore nothing. To bring the snapshot back, follow %s: check it in a cluster of its own, then delete this one (kubectl delete cluster %s --namespace %s) and run this upgrade again." $key $name $cluster $howto $cluster $namespace) -}}
{{- end -}}
{{- else if include "oneuptime.databaseMove.liveCluster" . -}}
{{- range ((lookup "v1" "PersistentVolumeClaim" $namespace "").items | default list) -}}
{{- if eq (index ((.metadata).labels | default dict) "cnpg.io/cluster") $cluster -}}
{{- fail (printf "%s is %s, but the volume %s of the deleted cluster %s is still there, and the cluster this upgrade creates would collide with it. Wait until kubectl get pvc --namespace %s -l cnpg.io/cluster=%s lists none, then run this upgrade again." $key $name .metadata.name $cluster $namespace $cluster) -}}
{{- end -}}
{{- end -}}
{{- if eq $recovery.kind "Backup" -}}
{{- $backup := dict -}}
{{- if $.Capabilities.APIVersions.Has "postgresql.cnpg.io/v1" -}}
{{- $backup = lookup "postgresql.cnpg.io/v1" "Backup" $namespace $name -}}
{{- end -}}
{{- if not $backup -}}
{{- fail (printf "%s is %s, but there is no Backup %s in the namespace %s, and CloudNativePG would wait for it without starting the cluster. kubectl get backups --namespace %s lists the ones there are; restore a VolumeSnapshot whose Backup is gone with postgresOperator.cnpg.recovery.volumeSnapshotName instead." $key $name $name $namespace $namespace) -}}
{{- end -}}
{{- $phase := toString (default "" (($backup).status).phase) -}}
{{- if ne $phase "completed" -}}
{{- fail (printf "%s is %s, but that Backup is %s, not completed, so it has no snapshot to restore. Pick a completed one: kubectl get backups --namespace %s." $key $name (default "not started" $phase) $namespace) -}}
{{- end -}}
{{- else -}}
{{- $snapshot := dict -}}
{{- if $.Capabilities.APIVersions.Has "snapshot.storage.k8s.io/v1" -}}
{{- $snapshot = lookup "snapshot.storage.k8s.io/v1" "VolumeSnapshot" $namespace $name -}}
{{- end -}}
{{- if not $snapshot -}}
{{- fail (printf "%s is %s, but there is no VolumeSnapshot %s in the namespace %s, and CloudNativePG would wait for it without starting the cluster. kubectl get volumesnapshots --namespace %s lists the ones there are." $key $name $name $namespace $namespace) -}}
{{- end -}}
{{- if not (($snapshot).status).readyToUse -}}
{{- fail (printf "%s is %s, but that VolumeSnapshot is not ready to use yet (kubectl get volumesnapshot %s --namespace %s), and CloudNativePG would wait for it without starting the cluster. Run this upgrade again once it is, or pick another one." $key $name $name $namespace) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.altinity.on" -}}
{{- $altinity := .Values.clickhouseOperator.altinity -}}
{{- if not (kindIs "invalid" $altinity.enabled) -}}
{{- if $altinity.enabled -}}true{{- end -}}
{{- else if and .Values.highAvailability .Values.clickhouse.enabled -}}
{{- if or (eq (toString (default "" $altinity.migrateFrom)) "standalone") (include "oneuptime.highAvailability.auto" . | fromYaml).clickhouse -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.altinity.moving" -}}
{{- if and (include "oneuptime.altinity.on" .) (eq (toString (default "" .Values.clickhouseOperator.altinity.migrateFrom)) "standalone") -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.altinity.cutover" -}}
{{- if and (include "oneuptime.altinity.moving" .) (eq (toString (default "" .Values.clickhouseOperator.altinity.migrateStep)) "cutover") -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.clickhouse.standalone" -}}
{{- if and .Values.clickhouse.enabled (or (not (include "oneuptime.altinity.on" .)) (include "oneuptime.altinity.moving" .)) -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.clickhouse.onAltinity" -}}
{{- if and (include "oneuptime.altinity.on" .) (or (not (include "oneuptime.altinity.moving" .)) (include "oneuptime.altinity.cutover" .)) -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.altinity.installationRendered" -}}
{{- if include "oneuptime.altinity.on" . -}}
{{- if not (include "oneuptime.altinity.moving" .) -}}
true
{{- else if and (include "oneuptime.altinity.cutover" .) (include "oneuptime.altinity.liveInstallation" . | fromYaml) -}}
true
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.altinity.liveInstallation" -}}
{{- if .Capabilities.APIVersions.Has "clickhouse.altinity.com/v1" -}}
{{- toYaml (lookup "clickhouse.altinity.com/v1" "ClickHouseInstallation" .Release.Namespace (printf "%s-clickhouse-altinity" .Release.Name)) -}}
{{- end -}}
{{- end -}}

{{/*
Whether Helm renders against a real cluster: lookup reads kube-system there,
and nothing under `helm template` (as oneuptime.cnpg.applyAfterInstall
decides it). "true" or nothing.
*/}}
{{- define "oneuptime.databaseMove.liveCluster" -}}
{{- if lookup "v1" "Namespace" "" "kube-system" -}}true{{- end -}}
{{- end -}}

{{/*
Refuses move values that cannot work, with the value to set. Renders nothing.
Not skipped by allowDatabaseLayoutChange: none of these is a layout change.
*/}}
{{- define "oneuptime.databaseMove.validate" -}}
{{- if .Values.highAvailability -}}
{{- $unsetCnpg := kindIs "invalid" .Values.postgresOperator.cnpg.enabled -}}
{{- $unsetAltinity := kindIs "invalid" .Values.clickhouseOperator.altinity.enabled -}}
{{- if and $unsetCnpg (not .Values.postgresql.enabled) -}}
{{- fail "highAvailability is true, which installs the CloudNativePG operator, but postgresql.enabled is false, so the chart cannot tell whether OneUptime uses a PostgreSQL of yours (externalPostgres) or one on CloudNativePG. Set postgresOperator.cnpg.enabled: false to use yours, and leave the operator out, or true to run it on CloudNativePG." -}}
{{- end -}}
{{- if and $unsetAltinity (not .Values.clickhouse.enabled) -}}
{{- fail "highAvailability is true, which installs the Altinity operator, but clickhouse.enabled is false, so the chart cannot tell whether OneUptime uses a ClickHouse of yours (externalClickhouse) or one on the Altinity operator. Set clickhouseOperator.altinity.enabled: false to use yours, and leave the operator out, or true to run it on the operator." -}}
{{- end -}}
{{- $pgUndecided := and $unsetCnpg (not .Values.postgresOperator.cnpg.migrateFrom) -}}
{{- $chUndecided := and $unsetAltinity (not .Values.clickhouseOperator.altinity.migrateFrom) -}}
{{- if and (or $pgUndecided $chUndecided) (not (include "oneuptime.highAvailability.auto" . | fromYaml).live) -}}
{{- fail "highAvailability is true, but the chart is rendered without a cluster to look at (helm template, as Argo CD and Flux render it, or a dry run on the client), so it cannot tell a new install, whose databases it runs on the operators, from one whose data is in the built-in PostgreSQL and ClickHouse, which must stay there. Set postgresOperator.cnpg.enabled and clickhouseOperator.altinity.enabled yourself: true for a new install, false for an install with data in the built-in databases, whose install notes then say how to move it." -}}
{{- end -}}
{{- end -}}
{{- $cnpg := .Values.postgresOperator.cnpg -}}
{{- $cnpgFrom := toString (default "" $cnpg.migrateFrom) -}}
{{- $cnpgStep := toString (default "" $cnpg.migrateStep) -}}
{{- if and $cnpgFrom (not (include "oneuptime.cnpg.on" .)) -}}
{{- fail "postgresOperator.cnpg.migrateFrom is standalone, but postgresOperator.cnpg.enabled is false: migrateFrom moves the built-in PostgreSQL's data onto CloudNativePG. Set postgresOperator.cnpg.enabled: true as well, or remove migrateFrom." -}}
{{- end -}}
{{- if and $cnpgStep (not $cnpgFrom) -}}
{{- fail "postgresOperator.cnpg.migrateStep is cutover, but postgresOperator.cnpg.migrateFrom is empty: the cutover copies the data of the built-in PostgreSQL that migrateFrom: standalone names. Set postgresOperator.cnpg.migrateFrom: standalone as well, or remove migrateStep." -}}
{{- end -}}
{{- if and (include "oneuptime.cnpg.moving" .) (not .Values.postgresql.enabled) -}}
{{- fail "postgresOperator.cnpg.migrateFrom is standalone, but postgresql.enabled is false, which removes the built-in PostgreSQL the data is copied from. Keep postgresql.enabled: true until the move is done; once migrateFrom is removed, the chart stops running it anyway." -}}
{{- end -}}
{{- if and (include "oneuptime.cnpg.cutover" .) (not (.Capabilities.APIVersions.Has "postgresql.cnpg.io/v1")) (include "oneuptime.databaseMove.liveCluster" .) -}}
{{- fail "postgresOperator.cnpg.migrateStep is cutover, but this Kubernetes cluster does not serve CloudNativePG's API yet, so nothing could run the cluster the data is copied into. Run this upgrade without migrateStep first: it installs the operator and keeps OneUptime on the built-in PostgreSQL. Then run it again with migrateStep: cutover." -}}
{{- end -}}
{{- $altinity := .Values.clickhouseOperator.altinity -}}
{{- $altinityFrom := toString (default "" $altinity.migrateFrom) -}}
{{- $altinityStep := toString (default "" $altinity.migrateStep) -}}
{{- if and $altinityFrom (not (include "oneuptime.altinity.on" .)) -}}
{{- fail "clickhouseOperator.altinity.migrateFrom is standalone, but clickhouseOperator.altinity.enabled is false: migrateFrom moves OneUptime from the built-in ClickHouse onto the Altinity operator. Set clickhouseOperator.altinity.enabled: true as well, or remove migrateFrom." -}}
{{- end -}}
{{- if and $altinityStep (not $altinityFrom) -}}
{{- fail "clickhouseOperator.altinity.migrateStep is cutover, but clickhouseOperator.altinity.migrateFrom is empty: the cutover moves OneUptime off the built-in ClickHouse that migrateFrom: standalone names. Set clickhouseOperator.altinity.migrateFrom: standalone as well, or remove migrateStep." -}}
{{- end -}}
{{- if and (include "oneuptime.altinity.moving" .) (not .Values.clickhouse.enabled) -}}
{{- fail "clickhouseOperator.altinity.migrateFrom is standalone, but clickhouse.enabled is false, which removes the built-in ClickHouse that keeps the telemetry so far. Keep clickhouse.enabled: true until you no longer need it; once migrateFrom is removed, the chart stops running it anyway." -}}
{{- end -}}
{{- if and (include "oneuptime.altinity.cutover" .) (not (.Capabilities.APIVersions.Has "clickhouse.altinity.com/v1")) (include "oneuptime.databaseMove.liveCluster" .) -}}
{{- fail "clickhouseOperator.altinity.migrateStep is cutover, but this Kubernetes cluster does not serve the Altinity operator's API yet, so nothing could run the ClickHouse OneUptime would switch to. Run this upgrade without migrateStep first: it installs the operator and keeps OneUptime on the built-in ClickHouse. Then run it again with migrateStep: cutover." -}}
{{- end -}}
{{- end -}}

{{/*
Refuses the upgrade that finishes a move (#13023) when its values change the
database the cutover made. Removing migrateFrom and migrateStep takes the
CloudNativePG Cluster (or the ClickHouseInstallation) into the release, and
Helm takes over an object that is there already as it runs: it records the
rendered object as its previous state and sends no change, so a value this
upgrade changes in it (the instances, the image, the volume's size) is in the
release but never reaches the object, and later upgrades patch from that
record, so it stays so until the value changes again. The finish upgrade is
the one whose move is done (the cutover's oneuptime.com/move-state: done on
the object) while the built-in StatefulSet it replaces is still there, which
this upgrade removes. Against a real cluster only. Renders nothing.
Tested in tests/database-move-postgres_test.yaml and
tests/database-move-clickhouse_test.yaml.
*/}}
{{- define "oneuptime.databaseMove.validateAdoption" -}}
{{- $release := .Release.Name -}}
{{- $namespace := .Release.Namespace -}}
{{- $finish := "Finish the move with the values the cutover ran with, changing nothing else, and change these in the upgrade after it, which applies them like any other change." -}}
{{- if and (include "oneuptime.cnpg.on" .) (not (include "oneuptime.cnpg.moving" .)) (eq (include "oneuptime.cnpg.moveState" .) "done") (lookup "apps/v1" "StatefulSet" $namespace (printf "%s-postgresql" $release)) -}}
{{- $live := (include "oneuptime.cnpg.liveCluster" . | fromYaml).spec | default dict -}}
{{- $rendered := (include "oneuptime.cnpg.cluster" . | fromYaml).spec | default dict -}}
{{- /* Each field the cluster has: one it lacks says nothing. */ -}}
{{- $diffs := list -}}
{{- if and $live.instances (ne (int $live.instances) (int (default 0 $rendered.instances))) -}}
{{- $diffs = append $diffs (printf "instances %d there, %d in this upgrade" (int (default 0 $live.instances)) (int (default 0 $rendered.instances))) -}}
{{- end -}}
{{- if and $live.imageName (ne (toString $live.imageName) (toString (default "" $rendered.imageName))) -}}
{{- $diffs = append $diffs (printf "imageName %s there, %s in this upgrade" (toString (default "none" $live.imageName)) (toString (default "none" $rendered.imageName))) -}}
{{- end -}}
{{- if and ($live.storage).size (ne (toString ($live.storage).size) (toString (default "" ($rendered.storage).size))) -}}
{{- $diffs = append $diffs (printf "storage size %s there, %s in this upgrade" (toString (default "none" ($live.storage).size)) (toString (default "none" ($rendered.storage).size))) -}}
{{- end -}}
{{- if $diffs -}}
{{- fail (printf "postgresOperator.cnpg.migrateFrom is removed, so this upgrade takes the CloudNativePG cluster %s-postgresql-cnpg, which the cutover made, into the release as it runs, and Helm does not change an object it takes over: what this upgrade's values change in it would never reach it (%s). %s" $release (join "; " $diffs) $finish) -}}
{{- end -}}
{{- end -}}
{{- $installation := dict -}}
{{- if and (include "oneuptime.altinity.on" .) (not (include "oneuptime.altinity.moving" .)) (lookup "apps/v1" "StatefulSet" $namespace (printf "%s-clickhouse-shard0" $release)) -}}
{{- $installation = include "oneuptime.altinity.liveInstallation" . | fromYaml -}}
{{- end -}}
{{- if eq (index ((($installation).metadata).annotations | default dict) "oneuptime.com/move-state" | default "") "done" -}}
{{- $rendered := include "oneuptime.altinity.installation" . | fromYaml -}}
{{- $diffs := list -}}
{{- /* The chart's installation has one cluster. */ -}}
{{- $layouts := list -}}
{{- range $object := list $installation $rendered -}}
{{- $layout := dict -}}
{{- with ((($object).spec).configuration).clusters -}}
{{- $layout = (first .).layout | default dict -}}
{{- end -}}
{{- $layouts = append $layouts $layout -}}
{{- end -}}
{{- range $field := list "shardsCount" "replicasCount" -}}
{{- $there := int (default 0 (index (index $layouts 0) $field)) -}}
{{- $here := int (default 0 (index (index $layouts 1) $field)) -}}
{{- if and $there (ne $there $here) -}}
{{- $diffs = append $diffs (printf "%s %d there, %d in this upgrade" $field $there $here) -}}
{{- end -}}
{{- end -}}
{{- $images := list -}}
{{- range $object := list $installation $rendered -}}
{{- $image := "" -}}
{{- range ((($object).spec).templates).podTemplates | default list -}}
{{- range ((.spec).containers | default list) -}}
{{- if eq (toString .name) "clickhouse" -}}{{- $image = toString .image -}}{{- end -}}
{{- end -}}
{{- end -}}
{{- $images = append $images $image -}}
{{- end -}}
{{- if and (index $images 0) (ne (index $images 0) (index $images 1)) -}}
{{- $diffs = append $diffs (printf "image %s there, %s in this upgrade" (default "none" (index $images 0)) (default "none" (index $images 1))) -}}
{{- end -}}
{{- $sizes := list -}}
{{- range $object := list $installation $rendered -}}
{{- $size := "" -}}
{{- range ((($object).spec).templates).volumeClaimTemplates | default list -}}
{{- if eq (toString .name) "data-volume-template" -}}{{- $size = toString ((((.spec).resources).requests).storage) -}}{{- end -}}
{{- end -}}
{{- $sizes = append $sizes $size -}}
{{- end -}}
{{- if and (index $sizes 0) (ne (index $sizes 0) (index $sizes 1)) -}}
{{- $diffs = append $diffs (printf "storage %s there, %s in this upgrade" (default "none" (index $sizes 0)) (default "none" (index $sizes 1))) -}}
{{- end -}}
{{- if $diffs -}}
{{- fail (printf "clickhouseOperator.altinity.migrateFrom is removed, so this upgrade takes the ClickHouseInstallation %s-clickhouse-altinity, which the cutover made, into the release as it runs, and Helm does not change an object it takes over: what this upgrade's values change in it would never reach it (%s). %s" $release (join "; " $diffs) $finish) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
What `helm install` and `helm upgrade` print about the operator-managed
databases (NOTES.txt). Each block starts with a blank line, as the other notes
do, and nothing is printed when there is nothing to say.

- synchronousReplicas one below the instances (#12872): every commit waits for
  every standby, so writes stop while any one of them restarts, unless
  dataDurability is preferred. Allowed, as CloudNativePG allows it, but said.
- migrateFrom: standalone (#12854): the step that comes next, and once the
  move is done, the built-in StatefulSet's volume the chart keeps.
- recovery (#12905): what to do once the cluster is restored, and to remove
  the value then.
*/}}
{{- define "oneuptime.databaseOperators.notes" }}
{{- $cnpg := .Values.postgresOperator.cnpg }}
{{- if include "oneuptime.cnpg.on" . }}
{{- $sync := int (default 0 $cnpg.synchronousReplicas) }}
{{- $instances := int (include "oneuptime.cnpg.instances" .) }}
{{- if and (gt $sync 0) (eq (add $sync 1) $instances) (ne (toString $cnpg.dataDurability) "preferred") }}

ACTION RECOMMENDED -- PostgreSQL stops taking writes while any one of its standbys is down.

postgresOperator.cnpg.synchronousReplicas is {{ $sync }} and the CloudNativePG
cluster has {{ $instances }} instances: every commit waits for {{ $sync }} standby(s),
and the cluster has exactly {{ $sync }}. While one of them restarts (a node
drain, a minor upgrade of PostgreSQL), PostgreSQL takes no writes, and
OneUptime stops recording monitor results until it is back. Set
postgresOperator.cnpg.instances to {{ add $sync 2 }}, or set
postgresOperator.cnpg.dataDurability: preferred to keep taking writes then,
on fewer copies.
{{- end }}
{{- end }}
{{- $release := .Release.Name }}
{{- $namespace := .Release.Namespace }}
{{- if include "oneuptime.cnpg.cutover" . }}

NEXT STEP -- finish moving OneUptime's PostgreSQL data onto CloudNativePG.

OneUptime runs on the CloudNativePG cluster {{ $release }}-postgresql-cnpg now:
the cutover copied the built-in PostgreSQL's data into it, and every table has
as many rows there (kubectl get cluster {{ $release }}-postgresql-cnpg
--namespace {{ $namespace }} -o jsonpath='{.metadata.annotations}' shows how
many). The built-in PostgreSQL still runs, read-only. Once OneUptime works as
you expect, remove postgresOperator.cnpg.migrateFrom and migrateStep and run
helm upgrade again, changing nothing else: that takes the cluster into the
release as it runs, stops the built-in PostgreSQL, and keeps its volume until
you delete it. To go back instead, helm rollback {{ $release }} to the
revision with migrateFrom alone (helm history {{ $release }} lists them): the
built-in PostgreSQL takes writes again, and misses what OneUptime wrote since.
{{- else if include "oneuptime.cnpg.moving" . }}

NEXT STEP -- copy OneUptime's PostgreSQL data into CloudNativePG.

postgresOperator.cnpg.migrateFrom is standalone: this {{ ternary "install" "upgrade" .Release.IsInstall }} brings the
CloudNativePG operator, and OneUptime keeps running on the built-in PostgreSQL
({{ $release }}-postgresql). To copy its data into a new CloudNativePG cluster
and switch OneUptime over, run the same upgrade with
postgresOperator.cnpg.migrateStep: cutover as well:

  helm upgrade {{ $release }} oneuptime/oneuptime --namespace {{ $namespace }} --reset-then-reuse-values --set postgresOperator.cnpg.migrateStep=cutover --timeout 2h

While it copies, OneUptime shows its data but cannot save changes. The copy
takes about as long as a pg_dump and pg_restore of the database: give
--timeout more than that. If anything fails, the upgrade fails, and OneUptime
runs on the built-in PostgreSQL as before. Details:
HelmChart/Docs/MigratePostgresStandaloneToOperator.md
{{- else if and (include "oneuptime.postgres.onCnpg" .) (lookup "v1" "PersistentVolumeClaim" $namespace (printf "data-%s-postgresql-0" $release)) }}

Note: the built-in PostgreSQL's volume data-{{ $release }}-postgresql-0 is still
there, with OneUptime's data from before it moved to CloudNativePG. Delete it
once you no longer need it:
kubectl delete pvc data-{{ $release }}-postgresql-0 --namespace {{ $namespace }}
{{- end }}
{{- $recovery := include "oneuptime.cnpg.recovery" . | fromYaml }}
{{- if and $recovery (include "oneuptime.cnpg.on" .) }}

NEXT STEP -- check the PostgreSQL data restored from a volume snapshot.

postgresOperator.cnpg.recovery.{{ $recovery.key }} is {{ $recovery.name }}: CloudNativePG
starts the cluster {{ $release }}-postgresql-cnpg from that {{ $recovery.kind }} when it
creates it. Once

  kubectl get cluster {{ $release }}-postgresql-cnpg --namespace {{ $namespace }}

says "Cluster in healthy state", check the data, clear the permissions
OneUptime cached, and start OneUptime again, as HelmChart/Docs/Postgres.md
("Restore the CloudNativePG cluster from a volume snapshot") says. Then
remove postgresOperator.cnpg.recovery from your values: it changes nothing
in a running cluster, but a cluster created again later would start from
that snapshot too.
{{- end }}
{{- if include "oneuptime.altinity.cutover" . }}

NEXT STEP -- finish switching OneUptime to the Altinity operator's ClickHouse.

OneUptime writes its telemetry to the ClickHouseInstallation
{{ $release }}-clickhouse-altinity now. The built-in ClickHouse still runs, with
the telemetry from before: copy what you want to keep
(HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md), then remove
clickhouseOperator.altinity.migrateFrom and migrateStep and run helm upgrade
again, changing nothing else. That takes the installation into the release as
it runs, stops the built-in ClickHouse, and keeps its volume until you delete
it.
{{- else if include "oneuptime.altinity.moving" . }}

NEXT STEP -- switch OneUptime to the Altinity operator's ClickHouse.

clickhouseOperator.altinity.migrateFrom is standalone: this {{ ternary "install" "upgrade" .Release.IsInstall }} brings the
Altinity operator and ClickHouse Keeper, and OneUptime keeps writing its
telemetry to the built-in ClickHouse ({{ $release }}-clickhouse). To start the
new ClickHouse and switch OneUptime to it, run the same upgrade with
clickhouseOperator.altinity.migrateStep: cutover as well:

  helm upgrade {{ $release }} oneuptime/oneuptime --namespace {{ $namespace }} --reset-then-reuse-values --set clickhouseOperator.altinity.migrateStep=cutover --timeout 30m

The upgrade waits for the new ClickHouse's pods to start, so give --timeout
the time they take to pull their images. The new ClickHouse starts empty. The
built-in one keeps the telemetry so far, and keeps running until you remove
migrateFrom, so you can copy what you want to keep:
HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md
{{- else if and (include "oneuptime.clickhouse.onAltinity" .) (lookup "v1" "PersistentVolumeClaim" $namespace (printf "data-%s-clickhouse-shard0-0" $release)) }}

Note: the built-in ClickHouse's volume data-{{ $release }}-clickhouse-shard0-0 is
still there, with OneUptime's telemetry from before it switched to the Altinity
operator. Delete it once you no longer need it:
kubectl delete pvc data-{{ $release }}-clickhouse-shard0-0 --namespace {{ $namespace }}
{{- end }}
{{- if .Values.highAvailability }}
{{- if and .Values.postgresql.enabled (not (include "oneuptime.cnpg.on" .)) }}

WARNING: highAvailability is on, but OneUptime's PostgreSQL is still a single
pod, the built-in StatefulSet {{ $release }}-postgresql, which holds this
install's data. highAvailability moves no data: it starts a new install's
databases on the operators. To move this one onto CloudNativePG, run:

  helm upgrade {{ $release }} oneuptime/oneuptime --namespace {{ $namespace }} --reset-then-reuse-values --set postgresOperator.cnpg.enabled=true --set postgresOperator.cnpg.migrateFrom=standalone

and then follow what it prints (HelmChart/Docs/MigratePostgresStandaloneToOperator.md).
{{- end }}
{{- if and .Values.clickhouse.enabled (not (include "oneuptime.altinity.on" .)) }}

WARNING: highAvailability is on, but OneUptime's ClickHouse is still a single
pod, the built-in StatefulSet {{ $release }}-clickhouse-shard0, which holds this
install's telemetry. highAvailability moves no data: it starts a new install's
databases on the operators. To switch this one to the Altinity operator, run:

  helm upgrade {{ $release }} oneuptime/oneuptime --namespace {{ $namespace }} --reset-then-reuse-values --set clickhouseOperator.altinity.enabled=true --set clickhouseOperator.altinity.migrateFrom=standalone

and then follow what it prints (HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md).
{{- end }}
{{- $valkey := include "oneuptime.valkey" . | fromYaml }}
{{- if $valkey.enabled }}
{{- $queueSetting := ($valkey.queue | default dict).enabled }}
{{- $externalQueue := ((include "oneuptime.externalValkey" . | fromYaml).queue) | default dict }}
{{- if and (not (include "oneuptime.valkeyQueue" . | fromYaml).enabled) (ne (toString $queueSetting) "false") (not $externalQueue.host) (not (($externalQueue.sentinel).enabled)) }}

Note: highAvailability adds the queue Valkey ({{ $release }}-valkey-queue), which
keeps OneUptime's queued jobs on a volume, to a new install only. To move this
install's queues to it, set valkey.queue.enabled: true. That is safe on a
running install: the worker pods move the jobs waiting in the cache Valkey
over to it.
{{- end }}

Note: highAvailability leaves the cache Valkey ({{ $release }}-valkey) a single
pod, which OneUptime waits for while it restarts. For a cache that fails over,
point OneUptime at a replicated Valkey of your own with Sentinel
(valkey.enabled: false and externalValkey.sentinel).
{{- end }}
{{- end }}
{{- end }}
