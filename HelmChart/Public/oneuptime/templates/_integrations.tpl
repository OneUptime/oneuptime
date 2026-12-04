{{/*
The credentials of OneUptime's integrations set in the values (#12865).

Set inline, a credential was rendered as a plain `value:` in the spec of every
pod that reads it, where whoever can read a Deployment or a Job could read it:
Kubernetes' built-in `view` role, which cannot read Secrets, kubectl describe,
Argo CD's UI. The chart keeps these in the Secret <release>-integrations
(templates/integrations-secret.yaml) instead, each under the name of the
variable that reads it, and the pods read them with secretKeyRef.

oneuptime.integrations.inline is that Secret's data, as JSON: the name of each
variable whose credential is set in the values, to the value its pods used to
get, trimmed as it was. A credential read from a Secret of yours (the
integration's existingSecret.name) is left out. The GitHub App's and billing's
are here; the integrations that already take an existingSecret (Slack,
Microsoft Teams, Zoom, Google Meet, the sign-in apps, Twilio, email) and the
exporter's headers still render their inline value in the spec.
*/}}
{{- define "oneuptime.integrations.inline" -}}
{{- $trimmed := dict -}}
{{- $raw := dict -}}
{{- $gitHub := .Values.gitHubApp | default dict -}}
{{- if not ($gitHub.existingSecret | default dict).name -}}
{{- $_ := set $trimmed "GITHUB_APP_CLIENT_SECRET" $gitHub.clientSecret -}}
{{- $_ := set $raw "GITHUB_APP_PRIVATE_KEY" $gitHub.privateKey -}}
{{- $_ := set $trimmed "GITHUB_APP_WEBHOOK_SECRET" $gitHub.webhookSecret -}}
{{- end -}}
{{- $billing := .Values.billing | default dict -}}
{{- if not ($billing.existingSecret | default dict).name -}}
{{- $_ := set $trimmed "BILLING_PRIVATE_KEY" $billing.privateKey -}}
{{- $_ := set $trimmed "BILLING_WEBHOOK_SECRET" $billing.webhookSecret -}}
{{- end -}}
{{- $data := dict -}}
{{- range $name, $value := $trimmed -}}
{{- $text := trim (toString (default "" $value)) -}}
{{- if $text -}}
{{- $_ := set $data $name $text -}}
{{- end -}}
{{- end -}}
{{- range $name, $value := $raw -}}
{{- $text := toString (default "" $value) -}}
{{- if $text -}}
{{- $_ := set $data $name $text -}}
{{- end -}}
{{- end -}}
{{- toJson $data -}}
{{- end -}}

{{/*
How a pod reads one credential of oneuptime.integrations.inline: the
valueFrom of its env entry when the values set it, else nothing, and the entry
renders its value as before:
  - name: BILLING_PRIVATE_KEY
    {{- with include "oneuptime.integrations.valueFrom" (dict "Values" $.Values "Release" $.Release "Name" "BILLING_PRIVATE_KEY" "Optional" $.IntegrationsOptional) }}
    {{- . | nindent 2 }}
    {{- else }}
    value: ...
    {{- end }}
*/}}
{{- /*
  Optional, true in the migrate Job when migrate.hook makes it a Helm hook: on
  an upgrade it is a pre-upgrade hook, which Helm runs before it applies the
  rest of the release, so on the upgrade that first renders
  <release>-integrations its pod would wait for a Secret that is not there
  until the hook timed out. On that one upgrade it runs without these
  credentials instead. The Deployments, applied after the Secret, find it,
  and do not start without it.
*/ -}}
{{- define "oneuptime.integrations.valueFrom" -}}
{{- $inline := include "oneuptime.integrations.inline" . | fromJson -}}
{{- if hasKey $inline .Name -}}
valueFrom:
  secretKeyRef:
    name: {{ printf "%s-integrations" .Release.Name | quote }}
    key: {{ .Name | quote }}
    {{- if .Optional }}
    optional: true
    {{- end }}
{{- end -}}
{{- end -}}

{{/*
An env entry whose value changes with oneuptime.integrations.inline, for the
pods that read <release>-integrations: Kubernetes does not restart a pod when
a Secret its environment reads changes, so this changes the pod template
instead, and the pods restart with the new credential, as they did while it
was in the spec. Renders nothing when the values set none.
*/}}
{{- define "oneuptime.integrations.revisionEnv" -}}
{{- $inline := include "oneuptime.integrations.inline" . -}}
{{- if ne $inline "{}" }}
- name: ONEUPTIME_INTEGRATIONS_REVISION
  value: {{ $inline | sha256sum | quote }}
{{- end -}}
{{- end -}}

{{/*
The env entry of a credential read from a Secret of yours, when its
existingSecret names one (gitHubApp, billing, openTelemetryExporter), else
nothing:
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" $.Values.billing.existingSecret "KeyOf" "privateKeyKey" "Key" "privateKey") }}
Secret is the existingSecret block, KeyOf the setting that names the key, and
Key the key read when that setting is empty.
*/}}
{{- define "oneuptime.integrations.existingSecretRef" -}}
{{- $secret := .Secret | default dict -}}
{{- $name := trim (toString (default "" $secret.name)) -}}
{{- if $name -}}
valueFrom:
  secretKeyRef:
    name: {{ $name | quote }}
    key: {{ trim (toString (default "" (index $secret .KeyOf))) | default .Key | quote }}
{{- end -}}
{{- end -}}
