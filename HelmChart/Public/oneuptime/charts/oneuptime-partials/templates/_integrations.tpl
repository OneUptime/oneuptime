{{/*
The credentials set in the values (#12865): the integrations' (the GitHub
App, Slack, Microsoft Teams, Zoom, Google Meet, the sign-in apps, Cloud
Connect, the cloud marketplaces, Twilio, email, billing), the headers of
OneUptime's own telemetry, and the server's keys and secrets for web push
(VAPID), Let's Encrypt and another ACME server (ssl.acme), CAPTCHA, Google
Analytics, the marketing and inbound email webhooks, Expo, the heartbeat's
address, which holds the key of the monitor it calls, and its secret
(selfMonitoring), the queue dashboard and the e2e cron's test user.

Set inline, each was rendered as a plain `value:` in the spec of every pod
that reads it, where whoever can read a Deployment, a Job or a CronJob could
read it: Kubernetes' built-in `view` role, which cannot read Secrets, kubectl
describe, Argo CD's UI. The chart keeps them in the Secret
<release>-integrations (templates/integrations-secret.yaml) instead, each
under the name of the variable that reads it, and the pods read them with
secretKeyRef. Each also takes a Secret of yours (its block's existingSecret),
which the pods read in its place.

oneuptime.integrations.inline is that Secret's data, as JSON: the name of each
variable whose credential is set in the values, to the value its pods used to
get, trimmed where its env entry trimmed it (oneuptime.envValue). A credential
a Secret of yours serves is left out, by the same test its env entry makes:
a name set in existingSecret (oneuptime.integrations.named), or, for the
blocks whose entries test the block itself, any existingSecret at all
(oneuptime.integrations.present). A new credential is one more entry here,
and the valueFrom below in its env entry.
*/}}
{{- define "oneuptime.integrations.inline" -}}
{{- $values := .Values -}}
{{- /* Each credential: its variable, its value, whether its env entry trims it, whether a Secret of yours serves it. */ -}}
{{- $credentials := list -}}

{{- $gitHub := $values.gitHubApp | default dict -}}
{{- $own := include "oneuptime.integrations.named" $gitHub.existingSecret -}}
{{- $credentials = append $credentials (list "GITHUB_APP_CLIENT_SECRET" $gitHub.clientSecret true $own) -}}
{{- $credentials = append $credentials (list "GITHUB_APP_PRIVATE_KEY" $gitHub.privateKey false $own) -}}
{{- $credentials = append $credentials (list "GITHUB_APP_WEBHOOK_SECRET" $gitHub.webhookSecret true $own) -}}

{{- $billing := $values.billing | default dict -}}
{{- $own = include "oneuptime.integrations.named" $billing.existingSecret -}}
{{- $credentials = append $credentials (list "BILLING_PRIVATE_KEY" $billing.privateKey true $own) -}}
{{- $credentials = append $credentials (list "BILLING_WEBHOOK_SECRET" $billing.webhookSecret true $own) -}}

{{- $exporter := $values.openTelemetryExporter | default dict -}}
{{- $credentials = append $credentials (list "OPENTELEMETRY_EXPORTER_OTLP_HEADERS" $exporter.headers true (include "oneuptime.integrations.named" $exporter.existingSecret)) -}}

{{- $twilio := $values.twilio | default dict -}}
{{- $credentials = append $credentials (list "GLOBAL_TWILIO_AUTH_TOKEN" $twilio.authToken true (include "oneuptime.integrations.named" $twilio.existingSecret)) -}}

{{- $smsProvider := $values.smsProvider | default dict -}}
{{- $credentials = append $credentials (list "GLOBAL_SMS_PROVIDER_SECRETS_JSON" $smsProvider.secretsJson true (include "oneuptime.integrations.named" $smsProvider.existingSecret)) -}}

{{- $callProvider := $values.callProvider | default dict -}}
{{- $credentials = append $credentials (list "GLOBAL_CALL_PROVIDER_SECRETS_JSON" $callProvider.secretsJson true (include "oneuptime.integrations.named" $callProvider.existingSecret)) -}}

{{- $sipGw := $values.sipVoiceGateway | default dict -}}
{{- if $sipGw.enabled -}}
{{- $own = include "oneuptime.integrations.named" $sipGw.existingSecret -}}
{{- $credentials = append $credentials (list "SIP_VOICE_GATEWAY_SECRET" $sipGw.gatewaySecret true $own) -}}
{{- $credentials = append $credentials (list "SIP_VOICE_GATEWAY_SIP_PASSWORD" ($sipGw.sip | default dict).password false $own) -}}
{{- end -}}

{{- $email := $values.email | default dict -}}
{{- $smtp := $email.smtp | default dict -}}
{{- $own = include "oneuptime.integrations.named" $email.existingSecret -}}
{{- $credentials = append $credentials (list "GLOBAL_EMAIL_SMTP_PASSWORD" $smtp.password true $own) -}}
{{- $credentials = append $credentials (list "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET" ($smtp.oauth | default dict).clientSecret true $own) -}}
{{- $credentials = append $credentials (list "GLOBAL_EMAIL_SENDGRID_API_KEY" ($email.sendgrid | default dict).apiKey true $own) -}}
{{- $credentials = append $credentials (list "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY" ($email.amazonSes | default dict).secretAccessKey true $own) -}}
{{- $credentials = append $credentials (list "GLOBAL_EMAIL_MAILGUN_API_KEY" ($email.mailgun | default dict).apiKey true $own) -}}
{{- $credentials = append $credentials (list "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN" ($email.postmark | default dict).serverToken true $own) -}}
{{- $credentials = append $credentials (list "GLOBAL_EMAIL_RESEND_API_KEY" ($email.resend | default dict).apiKey true $own) -}}

{{- $slack := $values.slackApp | default dict -}}
{{- $own = include "oneuptime.integrations.present" $slack.existingSecret -}}
{{- $credentials = append $credentials (list "SLACK_APP_CLIENT_SECRET" $slack.clientSecret true $own) -}}
{{- $credentials = append $credentials (list "SLACK_APP_SIGNING_SECRET" $slack.signingSecret false $own) -}}

{{- $teams := $values.microsoftTeamsApp | default dict -}}
{{- $credentials = append $credentials (list "MICROSOFT_TEAMS_APP_CLIENT_SECRET" $teams.clientSecret true (include "oneuptime.integrations.present" $teams.existingSecret)) -}}

{{- $zoom := $values.zoomApp | default dict -}}
{{- $own = include "oneuptime.integrations.present" $zoom.existingSecret -}}
{{- $credentials = append $credentials (list "ZOOM_APP_CLIENT_SECRET" $zoom.clientSecret false $own) -}}
{{- $credentials = append $credentials (list "ZOOM_APP_WEBHOOK_SECRET_TOKEN" $zoom.webhookSecretToken false $own) -}}

{{- $meet := $values.googleMeetApp | default dict -}}
{{- $credentials = append $credentials (list "GOOGLE_MEET_APP_CLIENT_SECRET" $meet.clientSecret false (include "oneuptime.integrations.present" $meet.existingSecret)) -}}

{{- $teamsMeetings := $values.microsoftTeamsMeetingsApp | default dict -}}
{{- $credentials = append $credentials (list "MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET" $teamsMeetings.clientSecret false (include "oneuptime.integrations.present" $teamsMeetings.existingSecret)) -}}

{{- $cloudConnect := ($values.cloudConnect | default dict).aws | default dict -}}
{{- $credentials = append $credentials (list "CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY" $cloudConnect.secretAccessKey false (include "oneuptime.integrations.present" $cloudConnect.existingSecret)) -}}

{{- $microsoftSignIn := $values.microsoftSignInApp | default dict -}}
{{- $credentials = append $credentials (list "MICROSOFT_SIGN_IN_CLIENT_SECRET" $microsoftSignIn.clientSecret false (include "oneuptime.integrations.present" $microsoftSignIn.existingSecret)) -}}

{{- $googleSignIn := $values.googleSignInApp | default dict -}}
{{- $credentials = append $credentials (list "GOOGLE_SIGN_IN_CLIENT_SECRET" $googleSignIn.clientSecret false (include "oneuptime.integrations.present" $googleSignIn.existingSecret)) -}}

{{- $marketplace := $values.cloudMarketplace | default dict -}}
{{- $aws := $marketplace.aws | default dict -}}
{{- $own = include "oneuptime.integrations.present" $aws.existingSecret -}}
{{- $credentials = append $credentials (list "AWS_MARKETPLACE_SECRET_ACCESS_KEY" $aws.secretAccessKey false $own) -}}
{{- $credentials = append $credentials (list "AWS_MARKETPLACE_EVENTS_SECRET" $aws.eventsSecret false $own) -}}
{{- $azure := $marketplace.azure | default dict -}}
{{- $credentials = append $credentials (list "AZURE_MARKETPLACE_CLIENT_SECRET" $azure.clientSecret false (include "oneuptime.integrations.present" $azure.existingSecret)) -}}
{{- $googleCloud := $marketplace.googleCloud | default dict -}}
{{- $credentials = append $credentials (list "GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY" $googleCloud.serviceAccountKey false (include "oneuptime.integrations.present" $googleCloud.existingSecret)) -}}
{{- $vercel := $marketplace.vercel | default dict -}}
{{- $credentials = append $credentials (list "VERCEL_MARKETPLACE_CLIENT_SECRET" $vercel.clientSecret false (include "oneuptime.integrations.present" $vercel.existingSecret)) -}}

{{- $vapid := $values.vapid | default dict -}}
{{- $credentials = append $credentials (list "VAPID_PRIVATE_KEY" $vapid.privateKey true (include "oneuptime.integrations.named" $vapid.existingSecret)) -}}

{{- $letsEncrypt := $values.letsEncrypt | default dict -}}
{{- $credentials = append $credentials (list "LETS_ENCRYPT_ACCOUNT_KEY" $letsEncrypt.accountKey true (include "oneuptime.integrations.named" $letsEncrypt.existingSecret)) -}}

{{- /* ssl.acme (#12984): another ACME server's account binding, and the DNS provider's for host's DNS-01. */ -}}
{{- $acme := ($values.ssl | default dict).acme | default dict -}}
{{- $acmeDns := $acme.dns01 | default dict -}}
{{- $own = include "oneuptime.integrations.named" $acme.existingSecret -}}
{{- $credentials = append $credentials (list "ACME_EAB_HMAC_KEY" ($acme.externalAccountBinding | default dict).hmacKey true $own) -}}
{{- $credentials = append $credentials (list "ACME_DNS_CLOUDFLARE_API_TOKEN" ($acmeDns.cloudflare | default dict).apiToken true $own) -}}
{{- $credentials = append $credentials (list "ACME_DNS_ROUTE53_SECRET_ACCESS_KEY" ($acmeDns.route53 | default dict).secretAccessKey true $own) -}}

{{- $captcha := $values.captcha | default dict -}}
{{- $credentials = append $credentials (list "CAPTCHA_SECRET_KEY" $captcha.secretKey false (include "oneuptime.integrations.named" $captcha.existingSecret)) -}}

{{- $googleAnalytics := ($values.analytics | default dict).googleAnalytics | default dict -}}
{{- $credentials = append $credentials (list "GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET" $googleAnalytics.measurementProtocolApiSecret false (include "oneuptime.integrations.named" $googleAnalytics.existingSecret)) -}}

{{- $marketingWebhook := ($values.marketing | default dict).webhook | default dict -}}
{{- $credentials = append $credentials (list "MARKETING_WEBHOOK_SECRET" $marketingWebhook.secret false (include "oneuptime.integrations.named" $marketingWebhook.existingSecret)) -}}

{{- $inboundEmail := $values.inboundEmail | default dict -}}
{{- $credentials = append $credentials (list "INBOUND_EMAIL_WEBHOOK_SECRET" $inboundEmail.webhookSecret false (include "oneuptime.integrations.named" $inboundEmail.existingSecret)) -}}

{{- $expo := $values.expo | default dict -}}
{{- $credentials = append $credentials (list "EXPO_ACCESS_TOKEN" $expo.accessToken false (include "oneuptime.integrations.named" $expo.existingSecret)) -}}

{{- /* The address of the monitor that watches this OneUptime from outside, which holds its key (#22198), and the secret it asks for (#16330). */ -}}
{{- $selfMonitoring := $values.selfMonitoring | default dict -}}
{{- $own = include "oneuptime.integrations.named" $selfMonitoring.existingSecret -}}
{{- $credentials = append $credentials (list "SELF_HEARTBEAT_URL" $selfMonitoring.heartbeatUrl true $own) -}}
{{- $credentials = append $credentials (list "SELF_HEARTBEAT_SECRET" $selfMonitoring.heartbeatSecret true $own) -}}

{{- $queueDashboard := $values.queueDashboard | default dict -}}
{{- $credentials = append $credentials (list "QUEUE_DASHBOARD_SECRET" $queueDashboard.secret false (include "oneuptime.integrations.named" $queueDashboard.existingSecret)) -}}

{{- /* Only while templates/e2e-cron.yml renders the e2e cron: nothing else reads it. */ -}}
{{- $e2e := ($values.cronJobs | default dict).e2e | default dict -}}
{{- if and $e2e.enabled (not ($values.deployment | default dict).disableDeployments) -}}
{{- $credentials = append $credentials (list "E2E_TEST_REGISTERED_USER_PASSWORD" $e2e.registeredUserPassword false (include "oneuptime.integrations.named" $e2e.existingSecret)) -}}
{{- end -}}

{{- $data := dict -}}
{{- range $credential := $credentials -}}
{{- if not (index $credential 3) -}}
{{- $text := toString (default "" (index $credential 1)) -}}
{{- if index $credential 2 -}}
{{- $text = trim $text -}}
{{- end -}}
{{- if $text -}}
{{- $_ := set $data (index $credential 0) $text -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toJson $data -}}
{{- end -}}

{{/*
Whether a Secret of yours serves a credential, for oneuptime.integrations.inline:
"true" when its existingSecret names one (the name, without the whitespace
around it), else nothing. As the entries of gitHubApp, billing,
openTelemetryExporter, twilio, email, vapid, letsEncrypt and the blocks
oneuptime.integrations.existingSecretRef reads test it.
*/}}
{{- define "oneuptime.integrations.named" -}}
{{- if trim (toString (default "" ((. | default dict).name))) -}}true{{- end -}}
{{- end -}}

{{/*
The same for the blocks whose env entries test existingSecret itself (Slack,
Microsoft Teams, Zoom, Google Meet, the sign-in apps, Cloud Connect, the cloud
marketplaces): "true" when it is set at all.
*/}}
{{- define "oneuptime.integrations.present" -}}
{{- if . -}}true{{- end -}}
{{- end -}}

{{/*
How a pod reads one credential of oneuptime.integrations.inline: the
valueFrom of its env entry when the values set it, else nothing, and the entry
renders its value as before:
  - name: BILLING_PRIVATE_KEY
    {{- with include "oneuptime.integrations.valueFrom" (dict "Inline" $integrations "Release" $.Release "Name" "BILLING_PRIVATE_KEY" "Optional" $.IntegrationsOptional) }}
    {{- . | nindent 2 }}
    {{- else }}
    value: ...
    {{- end }}
Inline is oneuptime.integrations.inline, read once by the env helper that
renders many entries (| fromJson); without it, give Values, and it is read
here.
*/}}
{{- /*
  Optional, true in the migrate Job when migrate.hook makes it a Helm hook: on
  an upgrade it is a pre-upgrade hook, which Helm runs before it applies the
  rest of the release, so on an upgrade that sets a credential for the first
  time its pod would wait for a Secret, or a key, that is not there until the
  hook timed out. On that upgrade it runs without that credential instead (and
  with the value before of one the upgrade changes). The Deployments, applied
  after the Secret, find it, and do not start without it.
*/ -}}
{{- define "oneuptime.integrations.valueFrom" -}}
{{- $inline := .Inline -}}
{{- if not (kindIs "map" $inline) -}}
{{- $inline = include "oneuptime.integrations.inline" . | fromJson -}}
{{- end -}}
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
An env entry whose value changes with the credentials a pod reads from
<release>-integrations: Kubernetes does not restart a pod when a Secret its
environment reads changes, so this changes the pod template instead, and the
pods restart with the new credential, as they did while it was in the spec.
Names, when given, are the variables the pod reads, so that it restarts only
for those (the nginx gateway, the probes, the global Runner); without them,
every credential but the e2e cron's, which the server's pods read. Inline as
for oneuptime.integrations.valueFrom. Renders nothing when the values set none
of them.
*/}}
{{- define "oneuptime.integrations.revisionEnv" -}}
{{- $inline := .Inline -}}
{{- if not (kindIs "map" $inline) -}}
{{- $inline = include "oneuptime.integrations.inline" . | fromJson -}}
{{- end -}}
{{- $read := dict -}}
{{- if .Names -}}
{{- range $name := .Names -}}
{{- if hasKey $inline $name -}}
{{- $_ := set $read $name (index $inline $name) -}}
{{- end -}}
{{- end -}}
{{- else -}}
{{- $read = omit $inline "E2E_TEST_REGISTERED_USER_PASSWORD" -}}
{{- end -}}
{{- if $read }}
- name: ONEUPTIME_INTEGRATIONS_REVISION
  value: {{ toJson $read | sha256sum | quote }}
{{- end -}}
{{- end -}}

{{/*
The env entry of a credential read from a Secret of yours, when its
existingSecret names one, else nothing:
  {{- with include "oneuptime.integrations.existingSecretRef" (dict "Secret" $.Values.billing.existingSecret "KeyOf" "privateKeyKey" "Key" "privateKey") }}
Secret is the existingSecret block, KeyOf the setting that names the key, and
Key the key read when that setting is empty. With Optional, a Secret without
Key does not keep the pod from starting, unless the setting names the key. For
the blocks that took no existingSecret before #12865: gitHubApp, billing,
openTelemetryExporter, captcha, analytics.googleAnalytics, marketing.webhook,
inboundEmail, expo, queueDashboard and cronJobs.e2e; and for selfMonitoring.
*/}}
{{- define "oneuptime.integrations.existingSecretRef" -}}
{{- $secret := .Secret | default dict -}}
{{- $name := trim (toString (default "" $secret.name)) -}}
{{- if $name -}}
{{- $key := trim (toString (default "" (index $secret .KeyOf))) -}}
valueFrom:
  secretKeyRef:
    name: {{ $name | quote }}
    key: {{ $key | default .Key | quote }}
    {{- if and .Optional (not $key) }}
    optional: true
    {{- end }}
{{- end -}}
{{- end -}}
