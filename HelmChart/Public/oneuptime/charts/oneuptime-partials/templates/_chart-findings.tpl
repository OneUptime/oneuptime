{{/*
What the chart finds wrong with its values as it renders (#12860), as data.

NOTES.txt prints these once, at the end of helm install and helm upgrade:
they scroll away in a CI log, and Argo CD, which renders the chart with
helm template, never shows them. So the chart also renders them into the
ConfigMap <release>-chart-findings (templates/chart-findings.yaml), which the
app mounts: Admin > OneUptime Health, POST /api/admin/health/doctor and
HelmChart/Public/diagnose.sh list them, each with its fix.

oneuptime.chartFindings returns them as JSON, {"findings": [...]}, worst
first as NOTES.txt orders them. Each finding:
  id        what it is, the same on every render: inbound-email-webhook-secret-missing
  severity  fix (NOTES.txt says ACTION REQUIRED: something fails until it is
            changed) or warn (WARNING, ACTION RECOMMENDED, IGNORED VALUES,
            DEPRECATED, a Note: worth a look, and OneUptime works)
  words     what is wrong and why, in one paragraph
  fix       what to change, and that helm upgrade applies it
  setting   the value to change
  covers    the id of the app's own finding that says the same, which the
            Health page then says once, in the chart's words (optional)

Each condition is the one its NOTES.txt block prints under, and reads the
same helpers. The NOTES.txt blocks left out say what a choice of the
operator's does, not that anything is wrong: the first-run text, the Secrets
an install reused, the global Runner switched off, private network monitoring
switched on, the KEDA bootstrap pass, a volume that grows, the size an install
runs (what scale: auto chose, or what no profile leaves out), the sizing
report, vLLM's endpoint and the way people come in. tests/chart-findings_test.yaml
renders each finding beside its NOTES.txt text, and Tests/Ops/HelmChartFindings.test.js
renders the chart twice and gets the same ConfigMap.

Deterministic: nothing in it changes between two renders of the same values
and cluster, so a GitOps tool sees no change.
*/}}
{{- define "oneuptime.chartFindings" -}}
{{- $findings := list -}}
{{- /* ACTION REQUIRED -- incoming email is refused until inboundEmail.webhookSecret is set. */ -}}
{{- if and .Values.inboundEmail .Values.inboundEmail.domain -}}
{{- $inboundEmailSecret := trim (toString (default "" .Values.inboundEmail.webhookSecret)) -}}
{{- $guidePlaceholders := list "your_secret" "your-secret" "replace-with-a-strong-random-secret" -}}
{{- if or (eq $inboundEmailSecret "") (eq $inboundEmailSecret "secret") (contains "please-change-this" $inboundEmailSecret) (has (lower $inboundEmailSecret) $guidePlaceholders) -}}
{{- $findings = append $findings (dict
  "id" "inbound-email-webhook-secret-missing"
  "severity" "fix"
  "setting" "inboundEmail.webhookSecret"
  "covers" "inbound-email-secret-missing"
  "words" "inboundEmail.domain is set, but inboundEmail.webhookSecret is empty or a placeholder, so incoming email is refused: OneUptime answers every email SendGrid delivers with 503, and none reaches an Incoming Email monitor or a workflow. SendGrid retries a refused email for up to three days."
  "fix" (printf "Set inboundEmail.webhookSecret to the long random value the Destination URL in SendGrid's Inbound Parse settings ends with, and run helm upgrade. If it ends with none, first change it to https://%s/incoming-email/sendgrid/ and a new long random value (openssl rand -hex 32 makes one). Details: https://oneuptime.com/docs/self-hosted/sendgrid-inbound-email" (toString .Values.host))
) -}}
{{- end -}}
{{- end -}}
{{- /* ACTION REQUIRED -- extraEnv overrides no longer reach the cache. */ -}}
{{- $legacyCacheEnv := list -}}
{{- range (.Values.extraEnv | default list) -}}
{{- if hasPrefix "REDIS_" (toString .name) -}}{{- $legacyCacheEnv = append $legacyCacheEnv (toString .name) -}}{{- end -}}
{{- end -}}
{{- if $legacyCacheEnv -}}
{{- $findings = append $findings (dict
  "id" "legacy-cache-extra-env"
  "severity" "fix"
  "setting" "extraEnv"
  "words" (printf "extraEnv sets %s, which no longer reach the cache: the app reads VALKEY_* first, and the chart sets those to its own cache, so your override is in the pod spec and ignored." (join ", " $legacyCacheEnv))
  "fix" "Rename them to VALKEY_* (VALKEY_HOST, VALKEY_PORT, VALKEY_PASSWORD, VALKEY_DB, VALKEY_USERNAME, VALKEY_IP_FAMILY, VALKEY_TLS_CA/CERT/KEY), or move the settings to externalValkey:, the supported way to point at a cache this chart does not run, and run helm upgrade."
) -}}
{{- end -}}
{{- /* WARNING -- extraEnv names a setting OneUptime does not read (_setting-names.tpl). */ -}}
{{- $unknownEnv := (include "oneuptime.unknownExtraEnvNames" . | fromJson).names -}}
{{- if $unknownEnv -}}
{{- $findings = append $findings (dict
  "id" "unknown-extra-env"
  "severity" "warn"
  "setting" "extraEnv"
  "words" (printf "extraEnv names a setting OneUptime does not read: %s. Each is in the pod spec and does nothing." (join ", " $unknownEnv))
  "fix" "Check each name against the settings reference, https://oneuptime.com/docs/self-hosted/settings-reference (npm run config -- check --kubernetes names the setting each probably means), correct or delete it, and run helm upgrade."
) -}}
{{- end -}}
{{- /* ACTION RECOMMENDED -- LOG_LEVEL in extraEnv overrides logLevel for some pods (_log-level.tpl). */ -}}
{{- $hiddenLogLevels := include "oneuptime.logLevel.inExtraEnv" . | fromJson -}}
{{- if $hiddenLogLevels.lines -}}
{{- $findings = append $findings (dict
  "id" "log-level-in-extra-env"
  "severity" "warn"
  "setting" (first $hiddenLogLevels.settings)
  "words" (printf "A LOG_LEVEL in extraEnv overrides logLevel for some pods, so changing logLevel or a service's own logLevel does nothing for them: %s" (join " " $hiddenLogLevels.lines))
  "fix" "Put the level in logLevel, or in the service's own logLevel (app.logLevel, worker.logLevel, criticalWorker.logLevel, telemetryWriter.logLevel, ingest.logLevel, globalRunner.logLevel, probes.<name>.logLevel), take LOG_LEVEL out of extraEnv, and run helm upgrade. To log more for a while without a rollout, raise a service's level in the Admin Dashboard: OneUptime Health > Diagnostic Logs."
) -}}
{{- end -}}
{{- /*
  ACTION REQUIRED -- <release>-nginx is a second way in to OneUptime, around
  your ingress controller or Gateway; WARNING -- trustedProxyHops is below
  what they need; and the rule or route custom domains need. As NOTES.txt
  works them out, from the same helpers (_edge.tpl).
*/ -}}
{{- $gatewayService := include "oneuptime.gateway.service" . | fromYaml -}}
{{- $gatewayFronted := eq (include "oneuptime.edge.fronted" .) "true" -}}
{{- if and $gatewayFronted (not .Values.deployment.disableDeployments) -}}
{{- $ingressOn := eq (include "oneuptime.ingress.rendered" .) "true" -}}
{{- $routesOn := eq (include "oneuptime.gatewayApi.rendered" .) "true" -}}
{{- $hops := int (include "oneuptime.trustedProxyHops" .) -}}
{{- $hopsSet := not (kindIs "invalid" .Values.trustedProxyHops) -}}
{{- $derivedHops := include "oneuptime.edge.derivedHops" . | fromYaml -}}
{{- $externalIPs := not (empty .Values.nginx.service.externalIPs) -}}
{{- /* The words for the way in: an ingress controller, a Gateway, or both. */ -}}
{{- $front := "your ingress controller" -}}
{{- $frontShort := "your controller" -}}
{{- $frontIt := "it" -}}
{{- $frontNeeds := "needs" -}}
{{- $frontGuide := "Use your own ingress controller" -}}
{{- if $routesOn -}}
{{- $frontGuide = "Use Gateway API" -}}
{{- if $ingressOn -}}
{{- $front = "your ingress controller and your Gateway" -}}
{{- $frontShort = "your controller and Gateway" -}}
{{- $frontIt = "them" -}}
{{- $frontNeeds = "need" -}}
{{- else -}}
{{- $front = "your Gateway" -}}
{{- $frontShort = "your Gateway" -}}
{{- end -}}
{{- end -}}
{{- if $derivedHops.exposed -}}
{{- $then := "" -}}
{{- if has $gatewayService.type (list "LoadBalancer" "NodePort") -}}
{{- $then = " with nginx.service.type=ClusterIP" -}}
{{- if $externalIPs -}}{{- $then = printf "%s and" $then -}}{{- end -}}
{{- end -}}
{{- if $externalIPs -}}{{- $then = printf "%s without nginx.service.externalIPs" $then -}}{{- end -}}
{{- if not $hopsSet -}}
{{- if $derivedHops.needs -}}
{{- $then = printf "%s: the chart then sets trustedProxyHops to %v." $then $derivedHops.needs -}}
{{- else -}}
{{- $then = printf "%s, and set trustedProxyHops for %s: see \"%s\" in the chart's docs/configuration.md." $then $frontShort $frontGuide -}}
{{- end -}}
{{- else if and $derivedHops.needs (lt $hops (int $derivedHops.needs)) -}}
{{- $then = printf "%s, and without trustedProxyHops, so the chart sets it to %v." $then $derivedHops.needs -}}
{{- else -}}
{{- $then = printf "%s." $then -}}
{{- end -}}
{{- $findings = append $findings (dict
  "id" "gateway-second-way-in"
  "severity" "fix"
  "setting" "nginx.service.type"
  "words" (printf "%s-nginx is a second way in to OneUptime, around %s: people come in through %s, and the gateway's own Service, %s-nginx (%s%s), takes visitors from outside the cluster too, around %s's TLS and any firewall in front of %s. With trustedProxyHops at %d, %s" .Release.Name $front $front .Release.Name $gatewayService.type (ternary ", with externalIPs" "" $externalIPs) $frontShort $frontIt $hops (ternary "whoever comes in that way chooses the address OneUptime sees." (printf "OneUptime sees everyone who comes through %s at one address." $frontShort) (ge $hops 2)))
  "fix" (printf "First point everything that still uses that address at %s: DNS records, the CNAME records of status pages and dashboards on custom domains, probes and OpenTelemetry exporters. Then run helm upgrade%s" $front $then)
) -}}
{{- else if and $derivedHops.needs (lt $hops (int $derivedHops.needs)) -}}
{{- $findings = append $findings (dict
  "id" "trusted-proxy-hops-too-low"
  "severity" "warn"
  "setting" "trustedProxyHops"
  "words" (printf "trustedProxyHops is %d, below the %v %s %s, so OneUptime sees everyone who comes through %s at one address: one visitor's failed sign-ins lock the others out, and IP allowlists match nobody." $hops $derivedHops.needs $front $frontNeeds $frontIt)
  "fix" (printf "Remove trustedProxyHops from your values so the chart sets it, or set it to %v, and run helm upgrade." $derivedHops.needs)
) -}}
{{- end -}}
{{- if or (.Values.statusPage).cnameRecord (.Values.dashboard).cnameRecord -}}
{{- if $ingressOn -}}
{{- $everyName := not (include "oneuptime.edge.hostName" .) -}}
{{- if .Values.ingress.hosts -}}
{{- $everyName = false -}}
{{- range .Values.ingress.hosts -}}
{{- if not .host -}}{{- $everyName = true -}}{{- end -}}
{{- end -}}
{{- end -}}
{{- if not $everyName -}}
{{- $findings = append $findings (dict
  "id" "custom-domains-no-ingress-rule"
  "severity" "warn"
  "setting" "ingress.hosts"
  "words" "Status pages and dashboards on custom domains reach OneUptime through the Ingress only with a rule for their names, and it has none."
  "fix" "Add an entry without host to ingress.hosts, give your ingress controller their certificates for HTTPS, and run helm upgrade. See \"Use your own ingress controller\" in the chart's docs/configuration.md."
) -}}
{{- end -}}
{{- end -}}
{{- if and $routesOn (not .Values.gatewayApi.customDomains) (include "oneuptime.gatewayApi.hostnames" . | fromYamlArray) -}}
{{- $findings = append $findings (dict
  "id" "custom-domains-no-gateway-route"
  "severity" "warn"
  "setting" "gatewayApi.customDomains"
  "words" "Status pages and dashboards on custom domains reach OneUptime through your Gateway only with a route for their names, and gatewayApi.customDomains is off."
  "fix" "Set gatewayApi.customDomains: true, give your Gateway a listener that takes those names, with their certificates for HTTPS, and run helm upgrade. See \"Use Gateway API\" in the chart's docs/configuration.md."
) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- /* WARNING: at full scale-out OneUptime could ask its databases for more than they accept. */ -}}
{{- with include "oneuptime.capacityBudgetWarnings" . -}}
{{- $findings = append $findings (dict
  "id" "capacity-over-budget"
  "severity" "warn"
  "setting" "deployment.databaseMaxOpenConnections"
  "words" (printf "At full scale-out OneUptime could ask its databases for more than they accept, and past that Postgres refuses new connections and ClickHouse refuses queries: %s" (include "oneuptime.chartFindings.lines" (dict "Lines" . "Separator" " ")))
  "fix" "Change one of the settings named above and run helm upgrade."
) -}}
{{- end -}}
{{- /* WARNING: some services autoscale on a resource their pods do not request. */ -}}
{{- with include "oneuptime.autoscalerRequestWarnings" . -}}
{{- $findings = append $findings (dict
  "id" "autoscaler-unmeasurable"
  "severity" "warn"
  "setting" "resources.requests"
  "words" (printf "Some services autoscale on a resource their pods do not request, so their HorizontalPodAutoscaler cannot measure them, never scales them down, and does not scale them at all when it can measure nothing: %s." (include "oneuptime.chartFindings.lines" (dict "Lines" . "Separator" "; ")))
  "fix" "Set the requests listed (a limit works too: Kubernetes copies it to the request) and run helm upgrade. If your cluster gives pods default requests itself, such as a LimitRange or GKE Autopilot, autoscaling already works and you can ignore this."
) -}}
{{- end -}}
{{- /* WARNING: some Node.js services run without a memory limit. */ -}}
{{- with include "oneuptime.unlimitedNodeServiceWarnings" . -}}
{{- $findings = append $findings (dict
  "id" "node-memory-unlimited"
  "severity" "warn"
  "setting" "resources.limits.memory"
  "words" (printf "Some Node.js services run without a memory limit, so each sizes its heap to 8096 MB and can grow until its node runs short of memory, when the kubelet evicts pods to make room: %s." (include "oneuptime.chartFindings.lines" (dict "Lines" . "Separator" "; ")))
  "fix" "Set the limits listed, at least twice what each service uses, and run helm upgrade."
) -}}
{{- end -}}
{{- /* WARNING: some services autoscale on a CPU target their pods cannot reach. */ -}}
{{- with include "oneuptime.singleProcessCpuWarnings" . -}}
{{- $findings = append $findings (dict
  "id" "cpu-target-unreachable"
  "severity" "warn"
  "setting" "autoscaling.targetCPUUtilizationPercentage"
  "words" (printf "Some services autoscale on a CPU target their pods cannot reach: each pod runs one Node.js process, which uses at most one CPU, so the autoscaler does not scale the service while its pods are saturated. %s" (include "oneuptime.chartFindings.lines" (dict "Lines" . "Separator" " ")))
  "fix" "Lower the target to the value shown, or request less CPU per pod and run more pods, then run helm upgrade."
) -}}
{{- end -}}
{{- /* WARNING: migrate.runtimeWaitTimeoutSeconds is not below the startup probe window. */ -}}
{{- if and .Values.migrate.enabled (not .Values.deployment.disableDeployments) .Values.startupProbe.enabled (not (kindIs "invalid" .Values.migrate.runtimeWaitTimeoutSeconds)) (not (include "oneuptime.migrate.runsAfterRelease" .)) -}}
{{- $migrationWait := int .Values.migrate.runtimeWaitTimeoutSeconds -}}
{{- $startupWindow := mul (sub (int .Values.startupProbe.failureThreshold) 1) (int .Values.startupProbe.periodSeconds) -}}
{{- if and (gt $migrationWait 0) (ge $migrationWait $startupWindow) -}}
{{- $findings = append $findings (dict
  "id" "migrate-wait-exceeds-startup-probe"
  "severity" "warn"
  "setting" "migrate.runtimeWaitTimeoutSeconds"
  "words" (printf "migrate.runtimeWaitTimeoutSeconds (%d) is not below the startup probe window (%d s), so a new pod that waits for the migrate Job is killed by its startup probe instead of giving up with an error that names the missing migrations, and backs off longer at every restart." $migrationWait $startupWindow)
  "fix" "Lower migrate.runtimeWaitTimeoutSeconds, or raise startupProbe.failureThreshold, and run helm upgrade."
) -}}
{{- end -}}
{{- end -}}
{{- /*
  WARNING: PgBouncer reaches a PostgreSQL of yours over TLS without checking
  its certificate (#13106). OneUptime Health judges the app's own connection
  (database-tls-unverified), but behind PgBouncer the app pods connect to
  PgBouncer and have no TLS settings of their own, so only the chart can say
  how PgBouncer connects: server_tls_sslmode require when
  externalPostgres.ssl.verify is off, or a pgbouncer.serverTls.sslmode that
  does not verify.
*/ -}}
{{- with include "oneuptime.pgbouncer.serverTlsUnchecked" . -}}
{{- $verify := eq (include "oneuptime.externalPostgres.sslVerify" $) "true" -}}
{{- $findings = append $findings (dict
  "id" "pgbouncer-tls-unverified"
  "severity" "warn"
  "setting" (ternary "pgbouncer.serverTls.sslmode" "externalPostgres.ssl.verify" $verify)
  "words" (printf "PgBouncer connects to your PostgreSQL with server_tls_sslmode %s, which does not check its certificate, and OneUptime's pods reach PostgreSQL only through PgBouncer: whoever can get between PgBouncer and PostgreSQL can pose as the database and read what OneUptime sends it." .)
  "fix" (ternary "Set pgbouncer.serverTls.sslmode to verify-full, or leave it empty, and run helm upgrade: with externalPostgres.ssl.verify true, PgBouncer then checks the certificate too." "Set externalPostgres.ssl.verify: true and run helm upgrade: PgBouncer then connects with verify-full, and accepts only a certificate signed for the database's host by the CA you gave, or by a public one." $verify)
) -}}
{{- end -}}
{{- /* ACTION RECOMMENDED -- OneUptime sees visitors at a node's address: when NOTES.txt says so, which a gateway that takes the PROXY protocol does not. */ -}}
{{- if include "oneuptime.gateway.visitorsAtNode" . -}}
{{- $findings = append $findings (dict
  "id" "visitor-addresses-at-node"
  "severity" "warn"
  "setting" "nginx.service.externalTrafficPolicy"
  "words" (printf "The %s-nginx Service hands every visitor to OneUptime from the address of the node they came through (externalTrafficPolicy Cluster, Kubernetes' default), so everyone who comes through one node is one visitor to OneUptime: one visitor's failed sign-ins can lock the others out, and IP allowlists see the node." .Release.Name)
  "fix" "If your load balancer passes visitors' addresses through (MetalLB, and the network load balancers of most clouds), set nginx.service.externalTrafficPolicy=Local and run helm upgrade, at a quiet time: until the load balancer's health check catches up, a node without a gateway pod refuses visitors. To keep things as they are, set it to Cluster."
) -}}
{{- end -}}
{{- /* ACTION RECOMMENDED -- nginx.trustedEdge.enabled lets everyone in: when NOTES.txt says so. */ -}}
{{- if include "oneuptime.gateway.trustedEdgeAtNode" . -}}
{{- $findings = append $findings (dict
  "id" "trusted-edge-at-node"
  "severity" "warn"
  "setting" "nginx.service.externalTrafficPolicy"
  "words" (printf "nginx.trustedEdge.enabled has the gateway answer host only to your CDN's addresses and the cluster's own private networks, and the %s-nginx Service hands it every connection from the address of the node it came through (externalTrafficPolicy Cluster), a private one: it lets everyone in, as if the setting were off." .Release.Name)
  "fix" "If your load balancer passes visitors' addresses through (MetalLB, and the network load balancers of most clouds), set nginx.service.externalTrafficPolicy=Local and run helm upgrade, at a quiet time: until the load balancer's health check catches up, a node without a gateway pod refuses visitors. If it ends the connection itself, have it send the PROXY protocol and set nginx.proxyProtocol.enabled."
) -}}
{{- end -}}
{{- /* ACTION RECOMMENDED -- the ClickHouse operator's own user still has the password its chart ships. */ -}}
{{- if .Values.clickhouseOperator.altinity.enabled -}}
{{- if eq (include "oneuptime.altinityOperator.password" .) (include "oneuptime.altinityOperator.shippedPassword" .) -}}
{{- $findings = append $findings (dict
  "id" "altinity-operator-shipped-password"
  "severity" "warn"
  "setting" "altinity-clickhouse-operator.secret.password"
  "words" "The ClickHouse operator's own user, clickhouse_operator, still has the password its chart ships to every installation. ClickHouse lets that user in only from the operator's pod, but its password should still be this installation's own."
  "fix" (printf "Set altinity-clickhouse-operator.secret.password to a long random value (openssl rand -hex 32 makes one), run helm upgrade, then restart the operator: kubectl rollout restart deployment/%s --namespace=%s" (include "oneuptime.altinityOperator.fullname" .) (include "oneuptime.altinityOperator.namespace" .))
) -}}
{{- end -}}
{{- end -}}
{{- /* IGNORED VALUES: probes.<name>.allowPrivateNetworkMonitors, with billing on. */ -}}
{{- if and .Values.billing.enabled (not .Values.deployment.disableDeployments) -}}
{{- $ignoredPrivateNetworkValues := list -}}
{{- range $key, $val := .Values.probes -}}
{{- if and (or (not (hasKey $val "enabled")) $val.enabled) (eq (toString $val.allowPrivateNetworkMonitors) "true") -}}
{{- $ignoredPrivateNetworkValues = append $ignoredPrivateNetworkValues (printf "probes.%s.allowPrivateNetworkMonitors" $key) -}}
{{- end -}}
{{- end -}}
{{- if $ignoredPrivateNetworkValues -}}
{{- $findings = append $findings (dict
  "id" "private-network-probes-ignored"
  "severity" "warn"
  "setting" (join ", " $ignoredPrivateNetworkValues)
  "words" (printf "billing.enabled is true, so %s %s ignored: these chart probes are global probes shared by every project on this instance, and stay public-only." (join ", " $ignoredPrivateNetworkValues) (ternary "is" "are" (eq (len $ignoredPrivateNetworkValues) 1)))
  "fix" "To monitor an internal target, deploy a private probe on that network and select it on the monitor. Remove the setting from your values when convenient."
) -}}
{{- end -}}
{{- end -}}
{{- /* IGNORED VALUES: runner. */ -}}
{{- if .Values.runner -}}
{{- $runnerWasOff := eq (toString .Values.runner.enabled) "false" -}}
{{- $findings = append $findings (dict
  "id" "runner-values-ignored"
  "severity" "warn"
  "setting" "runner"
  "words" (printf "The chart no longer runs the shared Runner, so nothing under runner: in your values is read: the bundled global Runner (globalRunner:) does the AI code fixes of every project that uses global Runners.%s" (ternary " You had turned the shared Runner off, so the code repositories on the Global Runner now get their AI code fixes from the global Runner." "" $runnerWasOff))
  "fix" (printf "Remove runner: from your values when convenient; its KEDA settings now go under globalRunner.keda.%s" (ternary " To keep those repositories off the global Runner, pick a Runner of your own for them in Code, or set globalRunner.enabled: false." "" $runnerWasOff))
) -}}
{{- end -}}
{{- /* DEPRECATED VALUES: redis, externalRedis. */ -}}
{{- $legacyCacheKeys := list -}}
{{- if .Values.redis -}}{{- $legacyCacheKeys = append $legacyCacheKeys "redis:" -}}{{- end -}}
{{- if .Values.externalRedis -}}{{- $legacyCacheKeys = append $legacyCacheKeys "externalRedis:" -}}{{- end -}}
{{- if $legacyCacheKeys -}}
{{- $findings = append $findings (dict
  "id" "deprecated-cache-values"
  "severity" "warn"
  "setting" (join ", " $legacyCacheKeys)
  "words" (printf "Your values still use %s: the cache and queue tier runs Valkey, and its values moved to valkey: and externalValkey:. They still work, and where you set the same setting under both, the old name wins." (join " and " $legacyCacheKeys))
  "fix" "Rename redis: to valkey: and externalRedis: to externalValkey: when convenient, and run helm upgrade. Nothing breaks until you do."
) -}}
{{- end -}}
{{- /* DEPRECATED VALUE: metalLb.enabled. */ -}}
{{- if (.Values.metalLb).enabled -}}
{{- $findings = append $findings (dict
  "id" "deprecated-metallb-enabled"
  "severity" "warn"
  "setting" "metalLb.enabled"
  "words" (printf "metalLb.enabled is deprecated: it turns on metalLb.ipAddressPool, so the chart creates the MetalLB address pool %s-metallb-address-pool for the gateway's Service." .Release.Name)
  "fix" "Set metalLb.ipAddressPool.enabled: true in its place when convenient, and run helm upgrade. Nothing changes when you do."
) -}}
{{- end -}}
{{- /* Note: a profile's volume size held back, and a volume that cannot shrink (lookup: not under helm template). */ -}}
{{- range $volume := ((include "oneuptime.persistence.volumes" . | fromYaml).volumes) -}}
{{- $state := include "oneuptime.persistence.state" (dict "Root" $ "Service" $volume.service) | fromYaml -}}
{{- if $state.held -}}
{{- $findings = append $findings (dict
  "id" (printf "volume-size-held-%s" $volume.service)
  "severity" "warn"
  "setting" $volume.sizeKey
  "words" (printf "The %s profile gives %s a %s volume, and this install's is %s. A profile sizes new volumes only, since a bigger disk costs more and cannot be shrunk again." (include "oneuptime.scale" $) $volume.service $state.held $state.live)
  "fix" (printf "To grow it, set %s: %s and run helm upgrade: the chart grows it in place." $volume.sizeKey $state.held)
) -}}
{{- end -}}
{{- if $state.shrink -}}
{{- $findings = append $findings (dict
  "id" (printf "volume-cannot-shrink-%s" $volume.service)
  "severity" "warn"
  "setting" $volume.sizeKey
  "words" (printf "%s is %s, below the %s %s's volume already has. A volume cannot shrink, so it stays %s." $volume.sizeKey $state.shrink $state.live $volume.service $state.live)
  "fix" (printf "Set %s to %s or more, and run helm upgrade." $volume.sizeKey $state.live)
) -}}
{{- end -}}
{{- end -}}
{{- /* Note: image.tag is release or latest, which moves to every new OneUptime release. */ -}}
{{- $imageTag := toString (.Values.image.tag | default "release") -}}
{{- if has (trimPrefix "enterprise-" $imageTag) (list "release" "latest") -}}
{{- $findings = append $findings (dict
  "id" "image-tag-floating"
  "severity" "warn"
  "setting" "image.tag"
  "words" (printf "image.tag is %s, which moves to every new OneUptime release: a pod that restarts - a node drain, an eviction - can come back on a newer version than the others before helm upgrade has run that version's migrations, and helm rollback cannot take the code back." $imageTag)
  "fix" "Set image.tag to a version (the published chart sets the one it was released with) and image.pullPolicy: IfNotPresent, and run helm upgrade."
) -}}
{{- end -}}
{{- /* HTTP/2 is off for host (nginx.http2: false), so OTLP over gRPC to it is refused. */ -}}
{{- $http2Host := trim (toString (default "" .Values.host)) -}}
{{- /* Let's Encrypt's certificate for host, or your own (#12971): either way the gateway serves host over HTTPS. */ -}}
{{- $gatewayProvisionsSsl := or (eq (include "oneuptime.ssl.provision" .) "true") (include "oneuptime.ownCertificate.secret" .) -}}
{{- if and .Values.nginx.enabled (not .Values.deployment.disableDeployments) $gatewayProvisionsSsl $http2Host (eq (toString .Values.nginx.http2) "false") -}}
{{- if hasPrefix "[" $http2Host -}}
{{- $http2Host = regexReplaceAll `^(\[[^\]]*\]).*$` $http2Host "${1}" -}}
{{- else -}}
{{- $http2Host = regexReplaceAll `:[0-9]*$` $http2Host "" -}}
{{- end -}}
{{- $findings = append $findings (dict
  "id" "http2-off"
  "severity" "warn"
  "setting" "nginx.http2"
  "words" (printf "HTTP/2 is off for %s (nginx.http2: false), so OTLP over gRPC to it is refused. OTLP over HTTP and browsers keep working over HTTP/1.1." $http2Host)
  "fix" "Once the gateway runs a fixed nginx, set nginx.http2: true in your values and run helm upgrade. Details: https://oneuptime.com/docs/self-hosted/hardening"
) -}}
{{- end -}}
{{- /* Note for GitOps (Argo CD / helm template): the keys and passwords the chart generates into the manifest. */ -}}
{{- $renderedKeys := list -}}
{{- if not (include "oneuptime.secrets.generateInCluster" .) -}}
{{- range $secret := (include "oneuptime.generatedSecrets" . | fromYaml).secrets -}}
{{- range $entry := $secret.keys -}}
{{- if not (hasKey $entry "value") -}}
{{- $renderedKeys = append $renderedKeys $entry.setting -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if $renderedKeys -}}
{{- $findings = append $findings (dict
  "id" "generated-secrets-in-manifest"
  "severity" "warn"
  "setting" "secrets.generateInCluster"
  "words" (printf "For GitOps (Argo CD, helm template): the chart generates %s into its manifest, as neither your values nor a Secret of yours sets them. helm install and helm upgrade keep them, and so does Flux; helm template, which Argo CD renders the chart with, makes new ones on every render: a new encryption key, which cannot read your data, database passwords the databases refuse, and new probes." (join ", " $renderedKeys))
  "fix" "With Argo CD, set gitops: argocd; with anything else built on helm template, set secrets.generateInCluster: true. A hook Job then makes them in the cluster, and keeps them. If you install with helm install or Flux, nothing needs to change: the next helm upgrade finds them in the cluster and clears this."
) -}}
{{- end -}}
{{- dict "findings" $findings | toJson -}}
{{- end -}}

{{/*
A warning helper's lines ("  - app: set app.resources.limits.memory") as one
run of text, for a finding's words: each line without its bullet, joined by
Separator.
*/}}
{{- define "oneuptime.chartFindings.lines" -}}
{{- $items := list -}}
{{- range (splitList "\n" .Lines) -}}
{{- $item := trimPrefix "- " (trim .) -}}
{{- if $item -}}{{- $items = append $items $item -}}{{- end -}}
{{- end -}}
{{- join .Separator $items -}}
{{- end -}}

{{/*
One field of a findings.txt line: no bar, which separates the fields, and no
line break, which separates the findings.
*/}}
{{- define "oneuptime.chartFindings.field" -}}
{{- regexReplaceAll "[|\\r\\n]+" (toString .) " " | trim -}}
{{- end -}}

{{/*
Where the app reads the findings: the ConfigMap mounted as a directory, so a
helm upgrade that changes them reaches a running pod without a restart (a
subPath mount would not be updated), and CHART_FINDINGS_FILE, which tells the
app that a chart wrote them (packages/Common/Server/Utils/InstanceHealth/
ChartFindings.ts). optional: an app pod starts even before the ConfigMap
exists; it then says on the Health page that it could not read them.
*/}}
{{- define "oneuptime.chartFindings.volume" -}}
- name: oneuptime-chart-findings
  configMap:
    name: {{ printf "%s-chart-findings" .Release.Name }}
    optional: true
{{- end -}}

{{- define "oneuptime.chartFindings.volumeMount" -}}
- name: oneuptime-chart-findings
  mountPath: /etc/oneuptime/chart-findings
  readOnly: true
{{- end -}}

{{- define "oneuptime.chartFindings.env" -}}
- name: CHART_FINDINGS_FILE
  value: /etc/oneuptime/chart-findings/findings.json
{{- end -}}
