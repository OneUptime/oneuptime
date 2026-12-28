{{- /*
  MetalLB, which gives the gateway's LoadBalancer Service an address on a
  cluster without a cloud load balancer, such as bare metal (metalLb.*,
  #12871).

  oneuptime.metalLb.pool: the address pool the chart creates for the gateway
  Service, as YAML (name, namespace, advertisement, addresses), or nothing
  when it creates none. metalLb.ipAddressPool.enabled turns it on, and so do
  metalLb.enabled, which once only had the Service ask for a pool the chart
  did not create, and metalLb.ipAdddressPool, misspelt, from older values
  files. A pool without addresses stops the render: MetalLB would have
  nothing to give the Service, which would wait for an address without end.

  metallb-address-pool.yaml renders the pool, metallb-advertisement.yaml what
  announces it, and nginx.yaml has the gateway Service ask for it.
  tests/metallb_test.yaml holds them to it.
*/}}
{{- define "oneuptime.metalLb.pool" }}
{{- $metalLb := .Values.metalLb | default dict }}
{{- $pool := $metalLb.ipAddressPool | default dict }}
{{- $legacyPool := $metalLb.ipAdddressPool | default dict }}
{{- $switches := list }}
{{- if $pool.enabled }}
{{- $switches = append $switches "metalLb.ipAddressPool.enabled" }}
{{- end }}
{{- if $legacyPool.enabled }}
{{- $switches = append $switches "metalLb.ipAdddressPool.enabled" }}
{{- end }}
{{- if $metalLb.enabled }}
{{- $switches = append $switches "metalLb.enabled" }}
{{- end }}
{{- if $switches }}
{{- $addresses := $pool.addresses | default $legacyPool.addresses | default list }}
{{- if not $addresses }}
{{- $several := gt (len $switches) 1 }}
{{- fail (printf "%s %s true, and metalLb.ipAddressPool.addresses lists no addresses, so MetalLB would have none to give the gateway Service, which would wait for one without end. Set metalLb.ipAddressPool.addresses to addresses on your network that nothing else uses, such as 192.0.2.10/32 or 192.0.2.10-192.0.2.20. To have the Service take its address from a pool of your own instead, turn %s off and name your pool in nginx.service.annotations, as metallb.io/address-pool. See \"MetalLB\" in the chart's docs/configuration.md." (join " and " $switches) (ternary "are" "is" $several) (ternary "them" "it" $several)) }}
{{- end }}
name: {{ printf "%s-metallb-address-pool" .Release.Name }}
namespace: {{ $pool.namespace | default "metallb-system" }}
advertisement: {{ $pool.advertisement | default "l2" }}
addresses:
  {{- toYaml $addresses | nindent 2 }}
{{- end }}
{{- end }}
