{{/*
The outbound proxy, set with one value (#12973): outboundProxy.httpsProxy,
.httpProxy and .noProxy, rendered as HTTPS_PROXY, HTTP_PROXY and NO_PROXY on
every pod that runs OneUptime's code - the app, worker, telemetry writer,
ingest, nginx (its Node.js sidecar asks Let's Encrypt for certificates), home,
the migrate and key-rotation Jobs, the global Runner, and each probe that sets
no probes.<key>.proxy of its own.

Before these values the proxy took extraEnv, set on each workload, and the
global Runner and the probes apart; and NO_PROXY had to name OneUptime's own
services, or their calls to each other went to the proxy. They no longer do:
OneUptime's Node.js code reaches its own services directly whatever NO_PROXY
says (Common/Server/Utils/OwnServiceHosts.ts). NO_PROXY still names them, for
what else in a pod reads it, such as Chromium in a probe's synthetic monitors.

  - oneuptime.outboundProxy.noProxy: noProxy's hosts, then this machine
    (localhost, 127.0.0.1, ::1) and every Service in the cluster: .svc, and
    .<global.clusterDomain>, which the chart names OneUptime's services under
    (<release>-app.<namespace>.svc.<clusterDomain>).
  - oneuptime.env.outboundProxy: the variables, for a pod whose merged
    extraEnv is ExtraEnv (a YAML string or a list). A name set there wins, as
    it did before these values: the chart renders none of its own of that
    name. Nothing at all without httpsProxy or httpProxy.

tests/outbound-proxy_test.yaml holds them to it.
*/}}

{{- define "oneuptime.outboundProxy.noProxy" -}}
{{- $proxy := .Values.outboundProxy | default dict -}}
{{- $entries := list -}}
{{- range (regexSplit "[\\s,]+" (toString ($proxy.noProxy | default "")) -1) -}}
{{- if . -}}
{{- $entries = append $entries . -}}
{{- end -}}
{{- end -}}
{{- $clusterDomain := trimAll "." (toString ((.Values.global).clusterDomain | default "cluster.local")) -}}
{{- $own := list "localhost" "127.0.0.1" "::1" ".svc" (printf ".%s" $clusterDomain) -}}
{{- join "," (uniq (concat $entries $own)) -}}
{{- end -}}

{{- define "oneuptime.env.outboundProxy" -}}
{{- $proxy := .Values.outboundProxy | default dict -}}
{{- $httpsProxy := trim (toString ($proxy.httpsProxy | default "")) -}}
{{- $httpProxy := trim (toString ($proxy.httpProxy | default "")) -}}
{{- if or $httpsProxy $httpProxy -}}
{{- $extraEnv := .ExtraEnv | default list -}}
{{- if kindIs "string" $extraEnv -}}
{{- $extraEnv = fromYamlArray $extraEnv -}}
{{- end -}}
{{- $setInExtraEnv := dict -}}
{{- range $extraEnv -}}
{{- if and (kindIs "map" .) .name -}}
{{- $_ := set $setInExtraEnv (toString .name) true -}}
{{- end -}}
{{- end -}}
{{- if and $httpsProxy (not (hasKey $setInExtraEnv "HTTPS_PROXY")) }}
- name: HTTPS_PROXY
  value: {{ $httpsProxy | quote }}
{{- end -}}
{{- if and $httpProxy (not (hasKey $setInExtraEnv "HTTP_PROXY")) }}
- name: HTTP_PROXY
  value: {{ $httpProxy | quote }}
{{- end -}}
{{- if not (hasKey $setInExtraEnv "NO_PROXY") }}
- name: NO_PROXY
  value: {{ include "oneuptime.outboundProxy.noProxy" . | quote }}
{{- end -}}
{{- end -}}
{{- end -}}
