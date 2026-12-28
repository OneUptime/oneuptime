{{/*
=============================================================================
How people reach OneUptime, and where TLS ends, each in one word (#12868):
the two answers configure.sh (HelmChart/Public/configure.sh) asks for, as the
Docker Compose installer asks for HTTPS. Each settles the values that have to
agree with it, which an operator otherwise sets one by one:

  exposure  how visitors come in.
              loadBalancer  the gateway's own LoadBalancer Service
              ingress       an ingress controller of yours, through the
                            chart's Ingress (as ingress.enabled)
              gateway       a Gateway of yours, through Gateway API routes
                            (as gatewayApi.enabled)
              nodePort      a port on every node: a NodePort gateway Service
            It turns the Ingress or the routes on, and gives the gateway's
            Service its type: LoadBalancer or NodePort, or behind an ingress
            controller or a Gateway, ClusterIP on a new install, as
            ingress.enabled and gatewayApi.enabled do (an upgrade keeps a
            LoadBalancer or NodePort Service, _edge.tpl). trustedProxyHops then
            follows as _edge.tpl works it out, with one difference: behind an
            ingress controller whose class the chart does not know - or no
            class, the cluster's default - it counts the one entry that
            ingress-nginx, Traefik, HAProxy, Contour and most others add, where
            ingress.enabled alone asks for trustedProxyHops. nginx.service.type,
            ingress.enabled, gatewayApi.enabled and trustedProxyHops, set, win.
  tls       where TLS ends.
              letsEncrypt   at the chart's gateway, with a certificate from
                            Let's Encrypt for host (ssl.provision)
              external      in front of OneUptime: your ingress controller,
                            Gateway, load balancer or CDN
              none          nowhere: plain HTTP
            It decides httpProtocol (https, or http for none) and
            ssl.provision (on for letsEncrypt alone). Those say the same thing
            as tls, and their defaults (http, false) cannot be told apart from
            a value set to them, so tls wins over the defaults, and the chart
            refuses a value set against it that it can tell apart: httpProtocol
            https with tls none, ssl.provision true with tls external or none.

Empty, the default, each leaves the chart as it was, byte for byte: the
values it would settle decide. tests/exposure-and-tls_test.yaml holds them to
it.
=============================================================================
*/}}

{{- define "oneuptime.exposure" -}}
{{- trim (toString (default "" (.Values).exposure)) -}}
{{- end -}}

{{- define "oneuptime.tls" -}}
{{- trim (toString (default "" (.Values).tls)) -}}
{{- end -}}

{{/*
The gateway Service's type that exposure names, LoadBalancer or NodePort, or
nothing: behind an ingress controller or a Gateway, _edge.tpl decides.
*/}}
{{- define "oneuptime.exposure.serviceType" -}}
{{- $exposure := include "oneuptime.exposure" . -}}
{{- if eq $exposure "loadBalancer" -}}
LoadBalancer
{{- else if eq $exposure "nodePort" -}}
NodePort
{{- end -}}
{{- end -}}

{{/*
HTTP_PROTOCOL: https or http as tls says, or httpProtocol without tls. With
your own certificate for host (ssl.certificate.existingSecret, #12971), which
the gateway serves host over HTTPS with, https, as with tls letsEncrypt:
oneuptime.ownCertificate.problem refuses it beside any tls.
*/}}
{{- define "oneuptime.httpProtocol" -}}
{{- $tls := include "oneuptime.tls" . -}}
{{- if $tls -}}
{{- ternary "http" "https" (eq $tls "none") -}}
{{- else if include "oneuptime.ownCertificate.secret" . -}}
https
{{- else -}}
{{- .Values.httpProtocol -}}
{{- end -}}
{{- end -}}

{{/*
Whether the gateway gets a certificate for host from Let's Encrypt itself
(PROVISION_SSL): "true", or nothing. tls letsEncrypt, or ssl.provision
without tls.
*/}}
{{- define "oneuptime.ssl.provision" -}}
{{- $tls := include "oneuptime.tls" . -}}
{{- if $tls -}}
{{- if eq $tls "letsEncrypt" -}}true{{- end -}}
{{- else if and (kindIs "map" .Values.ssl) .Values.ssl.provision -}}
true
{{- end -}}
{{- end -}}

{{/*
What is wrong with exposure and tls beside the values they settle, as the
sentence oneuptime.validateExposure fails with, or nothing. Values only, no
lookup, so it says the same under helm template.
*/}}
{{- define "oneuptime.exposureProblem" -}}
{{- $exposure := include "oneuptime.exposure" . -}}
{{- $tls := include "oneuptime.tls" . -}}
{{- $protocol := toString (default "" .Values.httpProtocol) -}}
{{- $provision := and (kindIs "map" .Values.ssl) .Values.ssl.provision -}}
{{- $service := (.Values.nginx).service | default dict -}}
{{- $type := toString ($service.type | default "") | default (include "oneuptime.exposure.serviceType" .) -}}
{{- $gatewayExternal := or (has $type (list "LoadBalancer" "NodePort")) (not (empty $service.externalIPs)) -}}
{{- $fronted := eq (include "oneuptime.edge.fronted" .) "true" -}}
{{- $name := lower (trimSuffix "." (regexReplaceAll `:[0-9]*$` (trim (toString (default "" .Values.host))) "")) -}}
{{- if and (has $exposure (list "loadBalancer" "nodePort")) (not (.Values.nginx).enabled) -}}
{{- printf "exposure is %s, which brings visitors in at the chart's gateway Service, and nginx.enabled is false, so the chart runs no gateway. Set nginx.enabled: true, or exposure: ingress or gateway to bring them in through an ingress controller or a Gateway of yours." $exposure -}}
{{- else if and (eq $tls "none") (eq $protocol "https") -}}
{{- print "tls is none, so people open OneUptime over plain HTTP, but httpProtocol is https. If TLS ends in front of OneUptime, at your ingress controller, Gateway, load balancer or CDN, set tls: external; otherwise remove httpProtocol from your values." -}}
{{- else if and $tls (ne $tls "letsEncrypt") $provision -}}
{{- printf "tls is %s, so the chart's gateway gets no certificate of its own, but ssl.provision is true, which has it get one for host from Let's Encrypt. To have it do that, set tls: letsEncrypt; otherwise remove ssl.provision from your values." $tls -}}
{{- else if eq $tls "letsEncrypt" -}}
{{- if not (.Values.nginx).enabled -}}
{{- print "tls is letsEncrypt, which has the chart's gateway get a certificate for host from Let's Encrypt, and nginx.enabled is false, so the chart runs no gateway. End TLS in front of OneUptime instead: set tls: external." -}}
{{- else if and $fronted (not $gatewayExternal) -}}
{{- printf "tls is letsEncrypt, which has the chart's gateway get a certificate for host from Let's Encrypt and serve it on %s-nginx, but people come in through %s, and that Service is internal (ClusterIP), so nobody reaches the certificate. End TLS there instead: set tls: external, and give it a certificate for host (cert-manager can get one from Let's Encrypt). Or set exposure: loadBalancer to bring people in at the gateway itself." .Release.Name (ternary "your ingress controller" "your Gateway" (eq (include "oneuptime.ingress.rendered" .) "true")) -}}
{{- else if or (not $name) (eq $name "localhost") (hasSuffix ".localhost" $name) (hasPrefix "[" $name) (regexMatch `^[0-9]+(\.[0-9]+){3}$` $name) -}}
{{- printf "tls is letsEncrypt, and host is %s: Let's Encrypt gives certificates to domain names, not to localhost or an IP address. Set host to the domain name people open OneUptime at, pointed at its address, or set tls: none until you have one." (toString (default "empty" .Values.host)) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Refuses what oneuptime.exposureProblem names, and renders nothing: every
pod that runs OneUptime (oneuptime.env.common), and the notes, call it
beside oneuptime.validateHost. Your own certificate's values with it
(templates/_own-certificate.tpl, #12971).
*/}}
{{- define "oneuptime.validateExposure" -}}
{{- with include "oneuptime.exposureProblem" . -}}
{{- fail . -}}
{{- end -}}
{{- include "oneuptime.validateOwnCertificate" . -}}
{{- end -}}
