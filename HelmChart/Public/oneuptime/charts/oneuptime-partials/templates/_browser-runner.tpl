{{- /*
The browser runner (packages/BrowserRunner, the oneuptime/browser-runner
image), where a probe's synthetic monitors run their scripts in Chromium and
Firefox. The probe image is the Rust probe, which has no browsers (#14006), so
every probe pod runs the browser runner beside the probe, and the probe sends
it each synthetic check at PROBE_BROWSER_RUNNER_URL with the key written to
PROBE_BROWSER_RUNNER_KEY_FILE.

A container in the probe's pod, not a Deployment and Service of its own:

  - it runs whatever script a monitor holds, so it listens on the pod's
    loopback address only and authenticates every submission with a per-start
    key written to a shared memory-backed emptyDir volume; as a Service, every
    pod in the cluster could reach it;
  - its browsers go out from the probe's pod, as the Node.js probe's browsers
    did, so a NetworkPolicy, an egress address or a firewall rule written for
    the probe means the same for its synthetic monitors;
  - and it scales with the probe: each replica has its own, so a probe never
    waits on another's browsers, and one runner's restart stops only its own
    probe's checks.

The probe's synthetic limits are the runner's now: the Chromium sandbox, the
disk and memory each check may use, and how many run at once. So is its proxy,
which its browsers went through (oneuptime.probe.proxyEnv, and the proxy names
of its extraEnv). The volumes the probe's browsers had, /tmp and /dev/shm, are
mounted here too, along with the shared key directory at
/run/oneuptime-browser-runner.

probes.<name>.browserRunner:
  enabled               false runs no runner: the probe's synthetic checks
                        then fail, saying no browser runner is configured.
  port                  where it listens, on 127.0.0.1 (4100).
  resources             the container's requests and limits
                        (oneuptime.probe.browserRunner.resources).
  containerSecurityContext
                        its securityContext, laid over what every container
                        gets by default (or platform.preset's), in place of
                        the chart-wide containerSecurityContext. Without a
                        seccomp profile of its own it has the probe's.
*/}}

{{- define "oneuptime.probe.browserRunner.enabled" -}}
{{- $runner := default dict .Probe.browserRunner -}}
{{- if or (not (hasKey $runner "enabled")) $runner.enabled -}}true{{- end -}}
{{- end -}}

{{/*
oneuptime.probe.browserRunner.resources: its requests and limits: what
browserRunner.resources sets, or the scale profile's, or the stock ones. Its
memory limit decides how many synthetic checks run at once. Up to 18.7.6 the
browsers ran in the probe's own container, so whoever wanted more of them
raised the limit in probes.<name>.resources: where browserRunner.resources is
empty, a limit there that is higher counts here too.
*/}}
{{- define "oneuptime.probe.browserRunner.resources" -}}
{{- $configured := (default dict .Probe.browserRunner).resources -}}
{{- $resources := include "oneuptime.effectiveResources" (dict "Service" "browserRunner" "Configured" $configured "Values" .Root.Values) | fromYaml -}}
{{- $probeLimit := ((.Probe.resources).limits).memory -}}
{{- if and (not $configured) $probeLimit -}}
{{- if gt (include "oneuptime.memoryToBytes" $probeLimit | int64) (include "oneuptime.memoryToBytes" $resources.limits.memory | int64) -}}
{{- $_ := set $resources.limits "memory" $probeLimit -}}
{{- end -}}
{{- end -}}
{{- if $resources -}}
{{- toYaml $resources -}}
{{- end -}}
{{- end -}}

{{- define "oneuptime.probe.browserRunner.port" -}}
{{- $runner := default dict .Probe.browserRunner -}}
{{- default 4100 $runner.port -}}
{{- end -}}

{{- /* The probe's settings that reach the runner on loopback with its per-start key. */}}
{{- define "oneuptime.probe.browserRunner.env" -}}
{{- if include "oneuptime.probe.browserRunner.enabled" . }}
- name: PROBE_BROWSER_RUNNER_URL
  value: {{ printf "http://127.0.0.1:%v" (include "oneuptime.probe.browserRunner.port" .) | quote }}
- name: PROBE_BROWSER_RUNNER_KEY_FILE
  value: "/run/oneuptime-browser-runner/key"
{{- end }}
{{- end -}}

{{- /* Shared memory-backed volume mount holding the per-start key file. */}}
{{- define "oneuptime.probe.browserRunner.keyVolumeMount" -}}
{{- if include "oneuptime.probe.browserRunner.enabled" . }}
- name: browser-runner-key
  mountPath: /run/oneuptime-browser-runner
{{- end }}
{{- end -}}

{{- define "oneuptime.probe.browserRunner.keyVolume" -}}
{{- if include "oneuptime.probe.browserRunner.enabled" . }}
- name: browser-runner-key
  emptyDir:
    medium: Memory
    sizeLimit: "1Mi"
{{- end }}
{{- end -}}

{{- /*
A probe's proxy: probes.<name>.proxy, or the chart's outbound proxy for a
probe that sets none of its own (#12973).
*/}}
{{- define "oneuptime.probe.proxyEnv" -}}
{{- $proxy := .Probe.proxy | default dict -}}
{{- if $proxy.httpProxyUrl }}
- name: HTTP_PROXY_URL
  value: {{ $proxy.httpProxyUrl | squote }}
{{- end }}
{{- if $proxy.httpsProxyUrl }}
- name: HTTPS_PROXY_URL
  value: {{ $proxy.httpsProxyUrl | squote }}
{{- end }}
{{- if $proxy.noProxy }}
- name: NO_PROXY
  value: {{ $proxy.noProxy | squote }}
{{- end }}
{{- if not (or $proxy.httpProxyUrl $proxy.httpsProxyUrl $proxy.noProxy) }}
{{- include "oneuptime.env.outboundProxy" (dict "Values" .Values "ExtraEnv" .ExtraEnv) }}
{{- end }}
{{- end -}}

{{- define "oneuptime.probe.browserRunner.container" -}}
{{- if include "oneuptime.probe.browserRunner.enabled" . }}
{{- $val := .Probe -}}
{{- $runner := default dict $val.browserRunner -}}
{{- $root := .Root -}}
{{- $ownSc := $runner.containerSecurityContext -}}
{{- /* Without a platform.preset, align the sidecar's UID with the Rust probe so both read/write the 0600 key file in /run/oneuptime-browser-runner. If the probe container sets runAsUser, match it; if podSecurityContext sets runAsUser, leave it unset on the sidecar so both containers inherit the pod's UID; otherwise default to the Rust probe image's 65532:65532. Under a preset, pod securityContext aligns both containers (or OpenShift SCC assigns one UID to the whole pod). */}}
{{- if and (not (include "oneuptime.platformPreset" $root)) (not $ownSc) (not $root.Values.containerSecurityContext) -}}
{{- $ownSc = dict "allowPrivilegeEscalation" false "capabilities" (dict "drop" (list "ALL")) -}}
{{- $podSc := $val.podSecurityContext -}}
{{- if not $podSc -}}
{{- $podSc = $root.Values.podSecurityContext -}}
{{- end -}}
{{- $podHasRunAsUser := and (kindIs "map" $podSc) (hasKey $podSc "runAsUser") (not (kindIs "invalid" (get $podSc "runAsUser"))) -}}
{{- $probeRunAs := dict -}}
{{- range (list $root.Values.probeContainerSecurityContext $val.containerSecurityContext) -}}
{{- if kindIs "map" . -}}
{{- if and (hasKey . "runAsUser") (not (kindIs "invalid" (get . "runAsUser"))) -}}
{{- $_ := set $probeRunAs "runAsUser" (get . "runAsUser") -}}
{{- end -}}
{{- if and (hasKey . "runAsGroup") (not (kindIs "invalid" (get . "runAsGroup"))) -}}
{{- $_ := set $probeRunAs "runAsGroup" (get . "runAsGroup") -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if hasKey $probeRunAs "runAsUser" -}}
{{- $_ := set $ownSc "runAsUser" (get $probeRunAs "runAsUser") -}}
{{- if hasKey $probeRunAs "runAsGroup" -}}
{{- $_ := set $ownSc "runAsGroup" (get $probeRunAs "runAsGroup") -}}
{{- end -}}
{{- else if not $podHasRunAsUser -}}
{{- $_ := set $ownSc "runAsUser" 65532 -}}
{{- $_ := set $ownSc "runAsGroup" 65532 -}}
{{- end -}}
{{- end -}}
{{- /* The seccomp profile probes.<name>.containerSecurityContext gives the probe is the one its browsers are to run under: a Localhost profile that lets Chromium's own sandbox work (syntheticMonitorChromiumSandboxEnabled). */}}
{{- $context := deepCopy ($ownSc | default $root.Values.containerSecurityContext | default dict) -}}
{{- with ($val.containerSecurityContext | default dict).seccompProfile -}}
{{- if not (hasKey ($runner.containerSecurityContext | default dict) "seccompProfile") -}}
{{- $_ := set $context "seccompProfile" . -}}
{{- end -}}
{{- end }}
- name: browser-runner
  image: {{ include "oneuptime.image" (dict "Values" $root.Values "ServiceName" "browser-runner") }}
  imagePullPolicy: {{ $root.Values.image.pullPolicy }}
  {{- include "oneuptime.securityContext.container" (dict "Values" $root.Values "Capabilities" $root.Capabilities "Own" $context "Pod" $val.podSecurityContext "User" "probe" "Indent" 2) }}
  env:
    # 127.0.0.1: nothing outside the pod reaches it.
    - name: BIND_HOST
      value: "127.0.0.1"
    - name: PORT
      value: {{ include "oneuptime.probe.browserRunner.port" . | quote }}
    - name: PROBE_BROWSER_RUNNER_KEY_FILE
      value: "/run/oneuptime-browser-runner/key"
    # The probe runs as many checks at once as both of them take.
    {{- if $val.syntheticMonitorMaxConcurrency }}
    - name: PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY
      value: {{ $val.syntheticMonitorMaxConcurrency | squote }}
    {{- end }}
    {{- if $val.syntheticMonitorMaxProcessTreeRssBytes }}
    - name: PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES
      value: {{ printf "%.0f" (float64 $val.syntheticMonitorMaxProcessTreeRssBytes) | squote }}
    {{- end }}
    - name: PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES
      value: {{ printf "%.0f" (float64 (default 268435456 $val.syntheticMonitorMaxDiskBytes)) | squote }}
    - name: PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED
      value: {{ default false $val.syntheticMonitorChromiumSandboxEnabled | squote }}
    - name: PROBE_ALLOW_PRIVATE_NETWORK_MONITORS
      value: {{ default false $val.allowPrivateNetworkMonitors | squote }}
    {{- with include "oneuptime.probe.proxyEnv" (dict "Probe" $val "Values" $root.Values "ExtraEnv" .ExtraEnv) }}{{ . | trim | nindent 4 }}{{- end }}
    {{- range (.ExtraEnv | default "[]" | fromYamlArray) }}
    {{- if has (toString .name) (list "HTTP_PROXY_URL" "HTTPS_PROXY_URL" "HTTP_PROXY" "HTTPS_PROXY" "NO_PROXY" "http_proxy" "https_proxy" "no_proxy") }}
    {{- toYaml (list .) | nindent 4 }}
    {{- end }}
    {{- end }}
    {{- with include "oneuptime.trustedCa.entries" (dict "Root" $root "Kind" "env") }}{{ . | trim | nindent 4 }}{{- end }}
  # It answers on 127.0.0.1 only, so the kubelet asks it from inside the
  # container, as the image's own HEALTHCHECK does. While it recycles its
  # browsers it answers 503 and exits; Kubernetes starts it again.
  livenessProbe:
    exec:
      command:
        - node
        - -e
        - "fetch('http://127.0.0.1:' + (process.env.PORT || 4100) + '/healthz').then((r) => process.exit(r.ok ? 0 : 1)).catch(() => process.exit(1))"
    periodSeconds: 30
    timeoutSeconds: 10
    failureThreshold: 3
  volumeMounts:
    - name: synthetic-runtime-tmp
      mountPath: /tmp
    - name: dshm
      mountPath: /dev/shm
    - name: browser-runner-key
      mountPath: /run/oneuptime-browser-runner
    {{- with include "oneuptime.trustedCa.entries" (dict "Root" $root "Kind" "volumeMount") }}{{ . | trim | nindent 4 }}{{- end }}
  {{- $browserRunnerResources := include "oneuptime.probe.browserRunner.resources" . | trim }}
  {{- if $browserRunnerResources }}
  resources:
    {{- $browserRunnerResources | nindent 4 }}
  {{- end }}
{{- end }}
{{- end -}}
