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
{{- if $cnpg.enabled -}}
{{- $sync := int (default 0 $cnpg.synchronousReplicas) -}}
{{- $instances := int (include "oneuptime.cnpg.instances" .) -}}
{{- if and (gt $sync 0) (ge $sync $instances) -}}
{{- fail (printf "postgresOperator.cnpg.synchronousReplicas is %d, but %s: the cluster has %d standby(s), and every commit would wait for %d, so PostgreSQL would take no writes. Set postgresOperator.cnpg.instances to %d (synchronousReplicas + 2, so writes go on while one standby restarts), or lower synchronousReplicas." $sync (include "oneuptime.cnpg.instancesSaid" .) (sub $instances 1) $sync (add $sync 2)) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
postgresOperator.cnpg.instances as a message says it: "postgresOperator.cnpg.instances
is 3", or, when the scale profile set it, "postgresOperator.cnpg.instances is 1,
which scale: medium makes 3".
*/}}
{{- define "oneuptime.cnpg.instancesSaid" -}}
{{- $configured := int (.Values.postgresOperator.cnpg.instances | default 1) -}}
{{- $instances := int (include "oneuptime.cnpg.instances" .) -}}
{{- if eq $configured $instances -}}
postgresOperator.cnpg.instances is {{ $instances }}
{{- else -}}
postgresOperator.cnpg.instances is {{ $configured }}, which scale: {{ include "oneuptime.scale" . }} makes {{ $instances }}
{{- end -}}
{{- end -}}

{{/*
What `helm install` and `helm upgrade` print about the operator-managed
databases (NOTES.txt). Each block starts with a blank line, as the other notes
do, and nothing is printed when there is nothing to say.

- synchronousReplicas one below the instances (#12872): every commit waits for
  every standby, so writes stop while any one of them restarts, unless
  dataDurability is preferred. Allowed, as CloudNativePG allows it, but said.
*/}}
{{- define "oneuptime.databaseOperators.notes" }}
{{- $cnpg := .Values.postgresOperator.cnpg }}
{{- if $cnpg.enabled }}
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
{{- end }}
