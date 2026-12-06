{{/*
The data volumes this release creates that name no storage class, so that
Kubernetes gives each the cluster's default one (#12866), as YAML: volumes, a
list of name (the volume's StatefulSet, cluster or installation, without the
release's name) and claim (its first claim, for a StatefulSet of the chart's
own; the operators name theirs). global.storageClass names a class for every
volume, and a datastore's own storageClass for its volume: "-" asks for the
empty class, which no default is given to.
*/}}
{{- define "oneuptime.storageClass.unnamed" -}}
{{- $volumes := list -}}
{{- if not .Values.global.storageClass -}}
{{- $release := .Release.Name -}}
{{- $all := list -}}
{{- if include "oneuptime.postgres.standalone" . -}}
{{- $all = append $all (dict "name" "postgresql" "class" .Values.postgresql.primary.persistence.storageClass "claim" (printf "data-%s-postgresql-0" $release)) -}}
{{- end -}}
{{- if include "oneuptime.cnpg.clusterRendered" . -}}
{{- $all = append $all (dict "name" "postgresql-cnpg" "class" ((.Values.postgresOperator.cnpg.persistence | default dict).storageClass)) -}}
{{- end -}}
{{- if include "oneuptime.clickhouse.standalone" . -}}
{{- $all = append $all (dict "name" "clickhouse" "class" .Values.clickhouse.persistence.storageClass "claim" (printf "data-%s-clickhouse-shard0-0" $release)) -}}
{{- end -}}
{{- $altinity := .Values.clickhouseOperator.altinity -}}
{{- if include "oneuptime.altinity.installationRendered" . -}}
{{- $all = append $all (dict "name" "clickhouse-altinity" "class" (($altinity.persistence | default dict).storageClass)) -}}
{{- end -}}
{{- if and (include "oneuptime.altinity.on" .) $altinity.keeper.enabled (not ($altinity.zookeeper.nodes | default list)) -}}
{{- $all = append $all (dict "name" "clickhouse-keeper" "class" (($altinity.keeper.persistence | default dict).storageClass) "claim" (printf "data-%s-clickhouse-keeper-0" $release)) -}}
{{- end -}}
{{- $valkey := include "oneuptime.valkey" . | fromYaml -}}
{{- if and $valkey.enabled $valkey.master.persistence.enabled -}}
{{- $all = append $all (dict "name" "valkey" "class" $valkey.master.persistence.storageClass "claim" (printf "data-%s-valkey-0" $release)) -}}
{{- end -}}
{{- $queueValkey := include "oneuptime.valkeyQueue" . | fromYaml -}}
{{- if and $queueValkey.enabled (($queueValkey.master).persistence).enabled -}}
{{- $all = append $all (dict "name" "valkey-queue" "class" $queueValkey.master.persistence.storageClass "claim" (printf "data-%s-valkey-queue-0" $release)) -}}
{{- end -}}
{{- if and .Values.vllm.enabled .Values.vllm.persistence.enabled -}}
{{- $all = append $all (dict "name" "vllm" "class" .Values.vllm.persistence.storageClass "claim" (printf "data-%s-vllm-0" $release)) -}}
{{- end -}}
{{- range $all -}}
{{- if not .class -}}
{{- $volumes = append $volumes (dict "name" .name "claim" (.claim | default "")) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toYaml (dict "volumes" $volumes) -}}
{{- end -}}

{{/*
What NOTES.txt says after `helm install` when the data volumes wait for a
default StorageClass the cluster does not have (#12866): helm install
succeeds, and their claims stay Pending, and so do the databases and every
pod that waits for them. It reads the cluster's classes (lookup) only on
install, and only when a volume names no class (oneuptime.storageClass.unnamed):
they are the cluster's, so a role limited to one namespace may not list them,
and Kubernetes refusing it fails the install. global.storageClassCheck: false
turns it off. A class is the default when either annotation says so, as
Kubernetes reads them. A volume whose first claim is there already, left by an
earlier install of the same name, binds to it, so it is not counted.

Only against a cluster: there .Capabilities holds every kind the API server
serves, StorageClass among them (helm install, and --dry-run=server), and
without one only the API groups' versions (helm template, which reads
nothing, and helm-unittest, whose stand-in cluster cannot list a kind it
holds none of, unless a test adds it). Tested in
tests/storage-class-check_test.yaml.
*/}}
{{- define "oneuptime.storageClassCheck" -}}
{{- if and .Release.IsInstall (ne (toString .Values.global.storageClassCheck) "false") (.Capabilities.APIVersions.Has "storage.k8s.io/v1/StorageClass") -}}
{{- $unnamed := (include "oneuptime.storageClass.unnamed" . | fromYaml).volumes -}}
{{- if $unnamed -}}
{{- $classes := lookup "storage.k8s.io/v1" "StorageClass" "" "" -}}
{{- if hasKey $classes "items" -}}
{{- $names := list -}}
{{- $default := false -}}
{{- range ($classes.items | default list) -}}
{{- $annotations := (.metadata).annotations | default dict -}}
{{- if or (eq (toString (get $annotations "storageclass.kubernetes.io/is-default-class")) "true") (eq (toString (get $annotations "storageclass.beta.kubernetes.io/is-default-class")) "true") -}}
{{- $default = true -}}
{{- end -}}
{{- $names = append $names (.metadata).name -}}
{{- end -}}
{{- if not $default -}}
{{- $waiting := list -}}
{{- range $unnamed -}}
{{- if not (and .claim (lookup "v1" "PersistentVolumeClaim" $.Release.Namespace .claim)) -}}
{{- $waiting = append $waiting .name -}}
{{- end -}}
{{- end -}}
{{- include "oneuptime.storageClass.warning" (dict "Release" .Release "Classes" $names "Volumes" $waiting) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The warning itself, for the volumes (Volumes) that wait for a default class,
given the cluster's StorageClasses (Classes), none of them the default.
Nothing when no volume waits. Tested with real helm in
Tests/Ops/HelmStorageClassWarning.test.js, as helm-unittest cannot stand in
for a cluster with no StorageClass.
*/}}
{{- define "oneuptime.storageClass.warning" -}}
{{- if .Volumes -}}
{{- $volumes := first .Volumes -}}
{{- if gt (len .Volumes) 1 -}}
{{- $volumes = printf "%s and %s" (join ", " (initial .Volumes)) (last .Volumes) -}}
{{- end -}}
{{- if .Classes -}}
{{- $class := ternary (first .Classes) "<name>" (eq (len .Classes) 1) }}

WARNING: none of this cluster's StorageClasses ({{ join ", " .Classes }}) is its default, and no class is named for the volumes of {{ $volumes }}, so their claims wait for a default one: they stay Pending, and so do the databases and every pod that waits for them.

Make {{ ternary $class "one of them" (eq (len .Classes) 1) }} the default, and Kubernetes gives it to the claims that wait:

  kubectl patch storageclass {{ $class }} -p '{"metadata":{"annotations":{"storageclass.kubernetes.io/is-default-class":"true"}}}'

Or name the class in this release's values, and leave the cluster without a default. A claim keeps the class it was made with, so uninstall, delete the claims that are Pending, and install again with it:

  helm uninstall {{ .Release.Name }} --namespace {{ .Release.Namespace }}
  kubectl get pvc --namespace {{ .Release.Namespace }}
  kubectl delete pvc --namespace {{ .Release.Namespace }} <each claim that is Pending>
  helm install {{ .Release.Name }} oneuptime/oneuptime --namespace {{ .Release.Namespace }} -f values.yaml --set global.storageClass={{ $class }}
{{- else }}

WARNING: this cluster has no StorageClass, so nothing makes the volumes of {{ $volumes }}: their claims stay Pending, and so do the databases and every pod that waits for them. Install a storage provisioner that makes a default StorageClass (your platform's CSI driver; on a single node, local-path-provisioner), and Kubernetes gives it to the claims that wait. Or make a PersistentVolume with no class for each claim yourself.
{{- end -}}
{{- end -}}
{{- end -}}
