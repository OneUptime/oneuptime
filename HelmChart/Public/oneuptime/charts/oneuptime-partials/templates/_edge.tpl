{{/*
How people reach OneUptime: through the chart's gateway (the nginx Deployment
and its <release>-nginx Service), on its own, behind an ingress controller of
yours (ingress.*, #12855), or behind a Gateway of yours through Gateway API
routes (gatewayApi.*, #12867). These helpers settle what the values leave
open, so every template and the notes agree:

  - oneuptime.ingress.rendered: whether the chart renders the Ingress.
  - oneuptime.gatewayApi.rendered: whether it renders Gateway API routes.
  - oneuptime.edge.fronted: whether people come in through a proxy of yours
    that the chart routes to, rather than to the gateway's own Service.
  - oneuptime.gateway.service: the gateway Service's type, and whether
    visitors can reach it from outside the cluster.
  - oneuptime.trustedProxyHops: how far into X-Forwarded-For OneUptime reads
    each visitor's address (TRUSTED_PROXY_HOPS).
  - oneuptime.ingress.class, .backend and .annotations: what the Ingress says.
  - oneuptime.gatewayApi.backend, .hostnames, .namesMeet and .listenersMeet:
    what the routes say, and whether two of them can meet on a listener.

tests/ingress-fronted-gateway_test.yaml and tests/gateway-api-routes_test.yaml
hold them to it. exposure (_exposure.tpl, #12868) says the same in one word:
ingress turns the Ingress on, gateway the routes, and loadBalancer or
nodePort names the gateway Service's type.
*/}}

{{- define "oneuptime.ingress.rendered" -}}
{{- if and (or (.Values.ingress).enabled (eq (include "oneuptime.exposure" .) "ingress")) (not (.Values.deployment).disableDeployments) -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.gatewayApi.rendered" -}}
{{- if and (or (.Values.gatewayApi).enabled (eq (include "oneuptime.exposure" .) "gateway")) (not (.Values.deployment).disableDeployments) -}}true{{- end -}}
{{- end -}}

{{- define "oneuptime.edge.fronted" -}}
{{- if or (eq (include "oneuptime.ingress.rendered" .) "true") (eq (include "oneuptime.gatewayApi.rendered" .) "true") -}}true{{- end -}}
{{- end -}}

{{/*
host as an Ingress rule names it: in lower case and without its port or a
final dot, which Kubernetes refuses there, and nothing for an IP address,
which it refuses too (a rule without a host matches every name).
*/}}
{{- define "oneuptime.edge.hostName" -}}
{{- $host := lower (trim (toString (default "" .Values.host))) -}}
{{- if not (hasPrefix "[" $host) -}}
{{- $name := trimSuffix "." (regexReplaceAll `:[0-9]*$` $host "") -}}
{{- if not (regexMatch `^[0-9]+(\.[0-9]+){3}$` $name) -}}
{{- $name -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The ingress class the Ingress is for: ingress.className, or the
kubernetes.io/ingress.class annotation, which GKE reads instead.
*/}}
{{- define "oneuptime.ingress.class" -}}
{{- $ingress := .Values.ingress | default dict -}}
{{- $annotations := $ingress.annotations | default dict -}}
{{- trim (toString ($ingress.className | default (get $annotations "kubernetes.io/ingress.class") | default "")) -}}
{{- end -}}

{{/*
The Service the Ingress forwards to, as YAML: its name and port
(ingress.serviceName and ingress.servicePort, or the gateway on
nginx.ports.http, or the app when nginx.enabled is false), and which of the
chart's Services it is: via is gateway, app, or empty for one of yours.
*/}}
{{- define "oneuptime.ingress.backend" -}}
{{- $ingress := .Values.ingress | default dict -}}
{{- $gateway := printf "%s-nginx" .Release.Name -}}
{{- $app := printf "%s-app" .Release.Name -}}
{{- $name := $ingress.serviceName | default (ternary $gateway $app .Values.nginx.enabled) -}}
{{- $via := "" -}}
{{- if and .Values.nginx.enabled (eq $name $gateway) -}}
{{- $via = "gateway" -}}
{{- else if eq $name $app -}}
{{- $via = "app" -}}
{{- end -}}
name: {{ $name }}
port: {{ $ingress.servicePort | default (ternary (int .Values.nginx.ports.http) (int .Values.app.ports.http) .Values.nginx.enabled) | int }}
via: {{ $via | quote }}
{{- end -}}

{{/*
How many entries an ingress controller of each known class appends to
X-Forwarded-For: the visitor's address for ingress-nginx (and F5's NGINX
Ingress Controller, which takes the same class name), Traefik and the AWS
Load Balancer Controller's ALB; the visitor's address and the load balancer's
own for Google's Application Load Balancers (GKE's gce and gce-internal).
*/}}
{{- define "oneuptime.ingress.knownEntries" -}}
{{- $appended := dict "nginx" 1 "traefik" 1 "alb" 1 "gce" 2 "gce-internal" 2 -}}
{{- $class := include "oneuptime.ingress.class" . -}}
{{- if hasKey $appended $class -}}
{{- get $appended $class -}}
{{- end -}}
{{- end -}}

{{/*
The entries the Ingress's controller appends, as the chart counts them: its
known class's (oneuptime.ingress.knownEntries), or with exposure: ingress,
the one entry most controllers add - the visitor's address - for a class the
chart does not know, or none named (the cluster's default). Otherwise
nothing: the chart cannot tell.
*/}}
{{- define "oneuptime.ingress.appendedEntries" -}}
{{- $known := include "oneuptime.ingress.knownEntries" . -}}
{{- if $known -}}
{{- $known -}}
{{- else if eq (include "oneuptime.exposure" .) "ingress" -}}
1
{{- end -}}
{{- end -}}

{{/*
The Service the Gateway API routes forward to, as YAML: the gateway on
nginx.ports.http, or the app on app.ports.http when nginx.enabled is false;
via says which (gateway or app), as for the Ingress.
*/}}
{{- define "oneuptime.gatewayApi.backend" -}}
{{- if .Values.nginx.enabled -}}
name: {{ printf "%s-nginx" .Release.Name }}
port: {{ int .Values.nginx.ports.http }}
via: gateway
{{- else -}}
name: {{ printf "%s-app" .Release.Name }}
port: {{ int .Values.app.ports.http }}
via: app
{{- end -}}
{{- end -}}

{{/*
The names the HTTPRoute for host answers, as a YAML list: gatewayApi.hostnames
in lower case, or host as oneuptime.edge.hostName gives it, or none - every
name the Gateway's listener takes - when host is an IP address, which a route
cannot name.
*/}}
{{- define "oneuptime.gatewayApi.hostnames" -}}
{{- $names := list -}}
{{- range ((.Values.gatewayApi).hostnames | default list) -}}
{{- $names = append $names (lower (trim (toString .))) -}}
{{- end -}}
{{- if not $names -}}
{{- with include "oneuptime.edge.hostName" . -}}
{{- $names = list . -}}
{{- end -}}
{{- end -}}
{{- toYaml $names -}}
{{- end -}}

{{/*
Whether two route hostnames (list a b) can name the same host: the same name,
or a wildcard (*.example.com) and a name under it.
*/}}
{{- define "oneuptime.gatewayApi.namesMeet" -}}
{{- $a := index . 0 -}}
{{- $b := index . 1 -}}
{{- if or (eq $a $b) (and (hasPrefix "*." $a) (hasSuffix (trimPrefix "*" $a) $b)) (and (hasPrefix "*." $b) (hasSuffix (trimPrefix "*" $b) $a)) -}}true{{- end -}}
{{- end -}}

{{/*
Whether routes with two parentRefs (dict "a" "b" "namespace") can attach to
the same listener: the same Gateway (a parentRef's namespace is the route's
when it names none), unless both name a listener, by sectionName or by port,
and those differ. A parentRef that names neither attaches to every listener
of its Gateway that takes the route.
*/}}
{{- define "oneuptime.gatewayApi.listenersMeet" -}}
{{- $a := .a -}}
{{- $b := .b -}}
{{- $gatewayA := list (default "gateway.networking.k8s.io" $a.group) (default "Gateway" $a.kind) (default .namespace $a.namespace) (toString $a.name) -}}
{{- $gatewayB := list (default "gateway.networking.k8s.io" $b.group) (default "Gateway" $b.kind) (default .namespace $b.namespace) (toString $b.name) -}}
{{- if eq (toJson $gatewayA) (toJson $gatewayB) -}}
{{- $apart := or (and $a.sectionName $b.sectionName (ne (toString $a.sectionName) (toString $b.sectionName))) (and $a.port $b.port (ne (int $a.port) (int $b.port))) -}}
{{- if not $apart -}}true{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The proxies that append to X-Forwarded-For in front of the app, by the way
people come in, as YAML:
  needs     what the ways in the chart routes need, when it knows and they
            agree. Behind an ingress controller of a known class: the
            entries its class appends, one for the chart's gateway behind it,
            and ingress.extraProxyHops for those in front of it. Behind a
            Gateway: one for the Gateway, which adds the visitor's address as
            ingress controllers do, one for the chart's gateway, and
            gatewayApi.extraProxyHops.
  hops      what TRUSTED_PROXY_HOPS is unless trustedProxyHops says: needs,
            or 1 (the gateway alone) without an Ingress or routes, or while
            the gateway's own Service takes visitors from outside the cluster
            too (exposed): past the gateway's own entry, OneUptime would read
            one that whoever comes in that way writes, and they would choose
            the address it sees. The notes say how to close that way in.
  exposed   whether that is why hops is 1.
  assumed   whether the controller's entries are the one most controllers
            add, which exposure: ingress counts for a class the chart does
            not know (oneuptime.ingress.appendedEntries).
  reason    instead of hops, why the chart cannot tell: the sentence
            oneuptime.trustedProxyHops fails with.
*/}}
{{- define "oneuptime.edge.derivedHops" -}}
{{- $ingressOn := eq (include "oneuptime.ingress.rendered" .) "true" -}}
{{- $routesOn := eq (include "oneuptime.gatewayApi.rendered" .) "true" -}}
{{- if or $ingressOn $routesOn -}}
{{- $external := (include "oneuptime.gateway.service" . | fromYaml).external -}}
{{- $exposed := false -}}
{{- $assumed := false -}}
{{- $needs := list -}}
{{- $reason := "" -}}
{{- if $ingressOn -}}
{{- $class := include "oneuptime.ingress.class" . -}}
{{- $appended := include "oneuptime.ingress.appendedEntries" . -}}
{{- $assumed = and (ne $appended "") (eq (include "oneuptime.ingress.knownEntries" .) "") -}}
{{- $backend := include "oneuptime.ingress.backend" . | fromYaml -}}
{{- $throughGateway := ternary 1 0 (eq $backend.via "gateway") -}}
{{- $inFront := int ((.Values.ingress).extraProxyHops | default 0) -}}
{{- $guide := `See "Use your own ingress controller" in the chart's docs/configuration.md.` -}}
{{- if and (eq $backend.via "gateway") $external -}}
{{- $exposed = true -}}
{{- end -}}
{{- if not $backend.via -}}
{{- $reason = printf "ingress.serviceName is %q, a Service of yours rather than the chart's gateway (%s-nginx) or app (%s-app), so the chart cannot tell how many proxies add to X-Forwarded-For before OneUptime reads it. Set trustedProxyHops to that number: how far into X-Forwarded-For OneUptime reads each visitor's address. %s" $backend.name .Release.Name .Release.Name $guide -}}
{{- else if not $appended -}}
{{- $which := ternary (printf "ingress.className is %q" $class) "ingress.className is empty, so the cluster's default ingress class serves the Ingress" (ne $class "") -}}
{{- $reason = printf "%s, and the chart does not know how many proxies that ingress controller puts in front of OneUptime, so it cannot set trustedProxyHops: how far into X-Forwarded-For OneUptime reads each visitor's address. Set ingress.className to your controller's class if it is one the chart knows (nginx, traefik, alb, gce or gce-internal), or set trustedProxyHops: %d for a controller that adds the visitor's address to X-Forwarded-For, as most do, and 1 more for each proxy or CDN in front of it. %s" $which (add 1 $throughGateway $inFront) $guide -}}
{{- else -}}
{{- $needs = append $needs (add (int $appended) $throughGateway $inFront) -}}
{{- end -}}
{{- end -}}
{{- if $routesOn -}}
{{- $backend := include "oneuptime.gatewayApi.backend" . | fromYaml -}}
{{- if and (eq $backend.via "gateway") $external -}}
{{- $exposed = true -}}
{{- end -}}
{{- $needs = append $needs (add 1 (ternary 1 0 (eq $backend.via "gateway")) (int ((.Values.gatewayApi).extraProxyHops | default 0))) -}}
{{- end -}}
{{- $agreed := and (not $reason) (eq (len (uniq $needs)) 1) -}}
{{- if $agreed }}
needs: {{ first $needs }}
{{- end }}
{{- if $assumed }}
assumed: true
{{- end }}
{{- if $exposed }}
hops: 1
exposed: true
{{- else if $reason }}
reason: {{ $reason | quote }}
{{- else if not $agreed }}
reason: {{ printf "ingress.enabled and gatewayApi.enabled are both on, and the two ways in need a different trustedProxyHops: %d through your ingress controller (ingress class %s), and %d through your Gateway. OneUptime reads one count for everyone, so set trustedProxyHops yourself: %d, the lower, keeps everyone from choosing the address OneUptime sees, while those who come in the other way show at one of your proxies' addresses. See \"Use Gateway API\" in the chart's docs/configuration.md." (index $needs 0) (include "oneuptime.ingress.class" .) (index $needs 1) (min (index $needs 0) (index $needs 1)) | quote }}
{{- else }}
hops: {{ first $needs }}
{{- end }}
{{- else -}}
hops: 1
{{- end -}}
{{- end -}}

{{/*
TRUSTED_PROXY_HOPS: trustedProxyHops when set, 0 included (it ignores
X-Forwarded-For and uses the connecting address); otherwise what the way
people come in needs (oneuptime.edge.derivedHops), and when the chart cannot
tell, it says which value to set rather than guess: too low and every visitor
looks like your proxy, too high and visitors choose the address OneUptime sees.
*/}}
{{- define "oneuptime.trustedProxyHops" -}}
{{- if not (kindIs "invalid" .Values.trustedProxyHops) -}}
{{- .Values.trustedProxyHops -}}
{{- else -}}
{{- $derived := include "oneuptime.edge.derivedHops" . | fromYaml -}}
{{- if $derived.reason -}}
{{- fail $derived.reason -}}
{{- end -}}
{{- $derived.hops -}}
{{- end -}}
{{- end -}}

{{/*
The gateway Service (<release>-nginx), as YAML:
  type      nginx.service.type when set, or the type exposure names
            (loadBalancer, nodePort). Otherwise LoadBalancer, or ClusterIP
            when people come in through an ingress controller of yours
            (oneuptime.edge.fronted), so the gateway is no second way in around
            it - on a new install: an upgrade keeps a LoadBalancer or NodePort
            Service as it is, since a change releases its external address
            and whatever still uses that address stops working. Only setting
            nginx.service.type, or exposure loadBalancer or nodePort, changes
            it.
  explicit  whether nginx.service.type, or exposure, set it.
  kept      whether an upgrade kept the live Service's type where a new install
            would get ClusterIP (NOTES.txt says how to switch).
  external  whether visitors reach it from outside the cluster: a LoadBalancer
            or NodePort Service, or one with externalIPs.
lookup reads nothing under helm template, which renders as a new install does.
*/}}
{{- define "oneuptime.gateway.service" -}}
{{- $service := (.Values.nginx).service | default dict -}}
{{- $explicit := toString ($service.type | default "") | default (include "oneuptime.exposure.serviceType" .) -}}
{{- $fronted := eq (include "oneuptime.edge.fronted" .) "true" -}}
{{- $type := $explicit | default (ternary "ClusterIP" "LoadBalancer" $fronted) -}}
{{- $kept := false -}}
{{- if and (not $explicit) $fronted .Release.IsUpgrade -}}
{{- $live := lookup "v1" "Service" .Release.Namespace (printf "%s-nginx" .Release.Name) | default dict -}}
{{- $liveType := toString (dig "spec" "type" "" $live) -}}
{{- if has $liveType (list "LoadBalancer" "NodePort") -}}
{{- $kept = true -}}
{{- $type = $liveType -}}
{{- end -}}
{{- end -}}
type: {{ $type }}
explicit: {{ ne $explicit "" }}
kept: {{ $kept }}
external: {{ or (has $type (list "LoadBalancer" "NodePort")) (not (empty $service.externalIPs)) }}
{{- end -}}

{{/*
Whether OneUptime sees visitors at a node's address: "true" or empty. The
gateway's Service is one visitors reach from outside the cluster, no ingress
controller of yours fronts it, nginx.service.externalTrafficPolicy names no
choice, so Kubernetes' default (Cluster) hands every visitor to the gateway
from the address of the node they came through, and the gateway does not
take the PROXY protocol (nginx.proxyProtocol.enabled, #12980), which names
each visitor whatever the policy. NOTES.txt warns on it ("OneUptime sees
visitors at a node's address") and _chart-findings.tpl lists the finding
visitor-addresses-at-node on it, so OneUptime Health says what helm upgrade
says.
*/}}
{{- define "oneuptime.gateway.visitorsAtNode" -}}
{{- $service := include "oneuptime.gateway.service" . | fromYaml -}}
{{- $fronted := eq (include "oneuptime.edge.fronted" .) "true" -}}
{{- $proxyProtocol := eq (toString (dig "enabled" false (.Values.nginx.proxyProtocol | default (dict)))) "true" -}}
{{- if and .Values.nginx.enabled (not .Values.deployment.disableDeployments) $service.external (not $fronted) (not .Values.nginx.service.externalTrafficPolicy) (not $proxyProtocol) -}}
true
{{- end -}}
{{- end -}}

{{/*
Whether host takes everyone although nginx.trustedEdge.enabled is on: "true"
or empty. The gateway answers host only to connections from the CDN's
addresses and the cluster's private networks, by the address each one
reaches it from (templates/nginx.yaml). Its Service is one visitors reach
from outside the cluster, and its externalTrafficPolicy is not Local, so
kube-proxy hands the gateway every connection from the address of the node
it came through, a private one; and the gateway takes no PROXY protocol,
which would name the address the load balancer took it from. An ingress
controller or Gateway of yours in front of the gateway is refused in
templates/nginx.yaml. NOTES.txt warns on it ("nginx.trustedEdge.enabled
lets everyone in") and _chart-findings.tpl lists the finding
trusted-edge-at-node on it.
*/}}
{{- define "oneuptime.gateway.trustedEdgeAtNode" -}}
{{- $trustedEdge := eq (toString (dig "enabled" false (.Values.nginx.trustedEdge | default (dict)))) "true" -}}
{{- $proxyProtocol := eq (toString (dig "enabled" false (.Values.nginx.proxyProtocol | default (dict)))) "true" -}}
{{- if and .Values.nginx.enabled (not .Values.deployment.disableDeployments) $trustedEdge (not $proxyProtocol) -}}
{{- $service := include "oneuptime.gateway.service" . | fromYaml -}}
{{- if and $service.external (ne (toString .Values.nginx.service.externalTrafficPolicy) "Local") -}}
true
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
The Ingress's annotations: ingress.annotations, over what the controller of
its class needs to serve OneUptime (what you set wins):
  - nginx: request bodies of up to 50 MB (uploads; ingress-nginx refuses
    more than 1 MB by default) and 300 s to read and send (some requests take
    minutes), for ingress-nginx and for F5's NGINX Ingress Controller, which
    takes the same class name and needs live updates' WebSockets named.
  - alb: target-type ip when the Service it forwards to is internal
    (ClusterIP): the ALB's default, instance, needs a NodePort.
  - gce, gce-internal: the class as the kubernetes.io/ingress.class
    annotation, which GKE reads instead of spec.ingressClassName.
*/}}
{{- define "oneuptime.ingress.annotations" -}}
{{- $class := include "oneuptime.ingress.class" . -}}
{{- $backend := include "oneuptime.ingress.backend" . | fromYaml -}}
{{- $preset := dict -}}
{{- if eq $class "nginx" -}}
{{- $_ := set $preset "nginx.ingress.kubernetes.io/proxy-body-size" "50m" -}}
{{- $_ = set $preset "nginx.ingress.kubernetes.io/proxy-read-timeout" "300" -}}
{{- $_ = set $preset "nginx.ingress.kubernetes.io/proxy-send-timeout" "300" -}}
{{- $_ = set $preset "nginx.org/client-max-body-size" "50m" -}}
{{- $_ = set $preset "nginx.org/proxy-read-timeout" "300s" -}}
{{- $_ = set $preset "nginx.org/proxy-send-timeout" "300s" -}}
{{- $_ = set $preset "nginx.org/websocket-services" $backend.name -}}
{{- else if eq $class "alb" -}}
{{- $internal := eq $backend.via "app" -}}
{{- if eq $backend.via "gateway" -}}
{{- $internal = eq (include "oneuptime.gateway.service" . | fromYaml).type "ClusterIP" -}}
{{- end -}}
{{- if $internal -}}
{{- $_ := set $preset "alb.ingress.kubernetes.io/target-type" "ip" -}}
{{- end -}}
{{- else if has $class (list "gce" "gce-internal") -}}
{{- $_ := set $preset "kubernetes.io/ingress.class" $class -}}
{{- end -}}
{{- toYaml (merge (deepCopy ((.Values.ingress).annotations | default dict)) $preset) -}}
{{- end -}}
