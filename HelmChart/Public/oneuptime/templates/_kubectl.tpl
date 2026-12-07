{{- /*
The image the chart's kubectl Jobs run (#12862): the storage-grow hook that
grows a data volume, the one-pass Job that applies the KEDA and CloudNativePG
objects once their CRDs are served, the database moves, the cleanup
CronJobs, and under gitops: argocd the Jobs that make the release's keys and
sync the StatefulSets' volumes.

They ran bitnami/kubectl:latest, the only tag Bitnami still publishes: a
kubectl that could change under an install with no chart change, where every
other image the chart runs is pinned. And an air-gapped install never
mirrored it: the Jobs render only against a cluster (lookup) or with
features that are off, so the `helm template` that HelmChart/AirGap/install.sh
lists images from never showed it, and the first raise of a disk size left
the hook in ImagePullBackOff until `helm upgrade` timed out.

Now they run the release's own Runner image, which carries kubectl pinned by
version and checksum (packages/Runner/Dockerfile.tpl), and the bash and GNU
tools the Jobs' scripts use. It is pinned, signed and scanned with the
release, and global.imageRegistry and image.overrides.runner move it as they
move the global Runner. image.overrides.kubectl (or global.azure.images.kubectl)
still replaces it. air-gap.sh lists it whatever the values turn on, and
Tests/Ops/AirGapImagesComplete.test.js holds every image the chart can run to
that list.

Usage:
  image: {{`{{ include "oneuptime.kubectlImage" . | quote }}`}}
  resources:
    {{`{{- include "oneuptime.kubectlResources" . | nindent 4 }}`}}
*/}}
{{- define "oneuptime.kubectlImage" -}}
{{- if include "oneuptime.imageReplaced" (dict "Values" .Values "Key" "kubectl") -}}
{{- include "oneuptime.imageReference" (dict "Values" .Values "Key" "kubectl" "Default" "") -}}
{{- else -}}
{{- include "oneuptime.image" (dict "Values" .Values "ServiceName" "runner") -}}
{{- end -}}
{{- end -}}

{{- /*
"true" when global.azure.images.<Key> or image.overrides.<Key> replaces the
image of that key, as oneuptime.imageReference reads them.
*/}}
{{- define "oneuptime.imageReplaced" -}}
{{- $azure := get ((((.Values.global).azure).images) | default dict) .Key -}}
{{- $override := get (((.Values.image).overrides) | default dict) .Key -}}
{{- if or (and $azure (kindIs "map" $azure) $azure.image) (and (kindIs "map" $override) $override.repository) (and $override (kindIs "string" $override)) -}}
true
{{- end -}}
{{- end -}}

{{- /*
What a kubectl Job's container asks for: one kubectl at a time, as the helm
test pod asks. Without it the Jobs were BestEffort, and a namespace whose
ResourceQuota asks every pod for requests refused them.
*/}}
{{- define "oneuptime.kubectlResources" -}}
requests:
  cpu: 50m
  memory: 64Mi
limits:
  memory: 256Mi
{{- end -}}
