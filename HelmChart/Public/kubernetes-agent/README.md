<!-- markdownlint-disable MD033 -->
<h1 align="center"><img alt="oneuptime logo" width=50% src="https://oneuptime.com/img/OneUptimePNG/7.png"/></h1>
<!-- markdownlint-enable MD033 -->

# OneUptime Kubernetes Agent

Collects cluster metrics, events and pod logs from your Kubernetes cluster and ships them to OneUptime via OpenTelemetry, with one `helm install` command. More is off until you turn it on, each with one value: **application traces (HTTP/gRPC via eBPF)**, with no code changes or per-app SDK setup (`--set ebpf.enabled=true`); **cost monitoring** (`--set cost.enabled=true`); **OS-level node metrics** (`--set hostMetrics.enabled=true`); and **continuous CPU profiles (eBPF flame graphs)** (`--set profiling.enabled=true`). `--set profile=full` turns on eBPF and cost monitoring together, with the Kubernetes AI agent.

Full docs: [Install the Kubernetes Agent](https://oneuptime.com/docs/monitor/kubernetes-agent).

## Quick start

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com
helm repo update

helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<A_UNIQUE_NAME_FOR_THIS_CLUSTER> \
  --set aiAgent.enabled=true
```

Your cluster appears in OneUptime within a few minutes.

**The quick start turns on AI investigations.** `aiAgent.enabled=true` runs the [Kubernetes AI agent](#kubernetes-ai-agent-ai-investigations-and-fixes), so OneUptime AI investigates incidents and alerts on this cluster with read-only `kubectl` and changes nothing. Fixes stay off until you allow them. The chart leaves the AI agent off unless `aiAgent.enabled` is set: to install without it, use `--set aiAgent.enabled=false` instead.

## Pick a preset

The `preset` option picks compatible defaults for your Kubernetes distribution — so you don't have to think about hostPath, Pod Security Standards, or which log collection mode to use.

| `preset` | Use for | Log collection |
| --- | --- | --- |
| `standard` *(default)* | Self-managed, **EKS on EC2**, **GKE Standard**, **AKS**, minikube, kind, k3s | DaemonSet reading `/var/log/pods` via hostPath (lowest overhead) |
| `gke-autopilot` | **GKE Autopilot** | Kubernetes API log tailer Deployment (no hostPath) |
| `eks-fargate` | **EKS Fargate** | Kubernetes API log tailer Deployment (no hostPath) |
| `openshift` | **OpenShift**: OpenShift Container Platform, ROSA, ARO, OKD | DaemonSet reading `/var/log/pods` via hostPath, under a security context constraint (SCC) the chart creates for it |
| `openshift-restricted` | **OpenShift**, where an admin will not add an SCC | Kubernetes API log tailer Deployment (no hostPath) |

On `gke-autopilot` and `eks-fargate` the preset also leaves out the eBPF auto-instrumentation and the continuous profiler, whatever `ebpf.enabled` and `profiling.enabled` say. Both run a privileged pod on every node: GKE Autopilot refuses privileged pods, and EKS Fargate runs neither privileged pods nor DaemonSets. To get application traces there, send them from your services with an OpenTelemetry SDK. `openshift-restricted` leaves them out too: see below.

**GKE Autopilot:**

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod \
  --set aiAgent.enabled=true \
  --set preset=gke-autopilot
```

**EKS Fargate:**

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod \
  --set aiAgent.enabled=true \
  --set preset=eks-fargate
```

**OpenShift:**

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod \
  --set aiAgent.enabled=true \
  --set preset=openshift
```

OpenShift admits a pod only under an SCC its service account may use, and until an admin grants more, that is `restricted-v2` (OpenShift 4.11 and later): no hostPath volumes, no privileged containers, and user IDs from the namespace's own range only. On the `openshift` preset the chart:

- Creates two SCCs, each used only by its pods' own service account. For a release named `kubernetes-agent`:
  - `kubernetes-agent-node-collector`, for the node collector: read-only hostPath mounts, as root with the SELinux type `spc_t`, since pod log files are not world-readable and RHCOS enforces SELinux. It stays unprivileged, with every capability dropped.
  - `kubernetes-agent-ebpf`, for the eBPF auto-instrumentation and the continuous profiler: privileged, in the host's PID namespace. Only while `ebpf.enabled` or `profiling.enabled` is on.
- Lets OpenShift assign the user and group IDs of every other pod, which then runs under `restricted-v2`.
- Stamps `oneuptime.kubernetes.distribution=openshift` on the agent's telemetry, and turns on the collector's `openshift` resource detector, which adds `cloud.provider` and `cloud.platform` (for example `aws_openshift`) on a cloud.

Creating the SCCs takes cluster-admin rights, as the chart's ClusterRole already does. With `serviceAccount.create=false`, every pod runs as the service account you name, and both SCCs are granted to it.

**OpenShift, where an admin will not add an SCC:**

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=prod \
  --set aiAgent.enabled=true \
  --set preset=openshift-restricted
```

`openshift` is the recommended preset on OpenShift. `openshift-restricted` is for a cluster whose admin will not add one: the chart creates no SCC and every pod runs under `restricted-v2`, the way `gke-autopilot` works. It is still OpenShift to the agent: unpinned user IDs, the `oneuptime.kubernetes.distribution` stamp, the `openshift` resource detector and OpenShift's own objects stay. What it gives up:

- **Pod logs from the nodes.** The log tailer reads them through the Kubernetes API, which costs one long-lived API connection per container.
- **Host metrics** (`hostMetrics`, off by default): disk I/O, filesystem inodes, NIC errors, paging and load average read the node's `/proc` and `/sys`, so they cannot be turned on. Node, pod and container metrics stay: the node collector still reads each kubelet, and its cAdvisor when `cadvisor.enabled` is on, over the network.
- **eBPF traces and the continuous profiler,** whatever `ebpf.enabled` and `profiling.enabled` say. To get application traces, send them from your services with an OpenTelemetry SDK.
- **Audit logs** (`auditLogs`), which are read from the node.

To get them back, move to `openshift` with `--set preset=openshift` on an upgrade, as a cluster admin.

**Control plane on OpenShift.** On both presets, `--set controlPlane.enabled=true` is enough for the API server, the scheduler and the controller manager. OpenShift runs several replicas of each behind a Service, so the chart finds every replica in the Service's EndpointSlices and scrapes it on its own, with the service account's token, in the jobs `kube-scheduler` and `kube-controller-manager`. Reading EndpointSlices is added to the ClusterRole only then. `controlPlane.<component>.endpoints`, when you set them, win for that component, and setting `controlPlane.<component>.insecureSkipVerify=false` checks each replica's certificate against OpenShift's service CA.

etcd asks for a client certificate, so it has a job only once `controlPlane.etcd.clientCertSecret` names a Secret that holds one. Copy OpenShift's own, as a cluster admin:

```bash
oc extract secret/etcd-metric-client --namespace openshift-etcd-operator --to=etcd-cert --confirm
oc extract configmap/etcd-metric-serving-ca --namespace openshift-etcd-operator --to=etcd-cert --confirm
oc create secret generic etcd-client-cert --namespace oneuptime-agent \
  --from-file=ca.crt=etcd-cert/ca-bundle.crt \
  --from-file=tls.crt=etcd-cert/tls.crt \
  --from-file=tls.key=etcd-cert/tls.key
rm -r etcd-cert
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set controlPlane.enabled=true \
  --set controlPlane.etcd.clientCertSecret=etcd-client-cert
```

The copy does not follow OpenShift's rotation of that certificate: run these again when etcd's metrics stop. A hosted control plane (ROSA with HCP, HyperShift) has no such pods in the cluster, so discovery finds nothing and those metrics stay empty; nothing else changes.

If you try the default `standard` preset on a cluster that blocks hostPath, the install fails with a Pod Security error. Re-install with `--set preset=gke-autopilot` (or `eks-fargate`) and it works. On OpenShift the install itself succeeds, but the pods that need more than `restricted-v2` are never created; the install notes say so, and `--set preset=openshift` fixes it.

## Kubernetes AI agent (AI investigations and fixes)

When an incident or alert is raised on this cluster, OneUptime AI investigates it. The **Kubernetes AI agent** gives it a terminal: it runs read-only `kubectl` the way an on-call engineer would (describe the failing pod, read its events, tail the crashing container's logs, check node capacity) and shows every command it ran on the incident page.

**It is off unless `aiAgent.enabled` is set, and read-only.** Every install command in this README sets it, and `profile=full` turns it on too. It is one small pod (image `oneuptime/agent`) that connects with the same `oneuptime.ingestionKey` (or legacy `oneuptime.apiKey`) and `clusterName` as the rest of the chart, so there is nothing to set up in the dashboard: the cluster's **AI → Agent** page shows it as Connected within a minute. To turn it off, pass `--set aiAgent.enabled=false`.

To add it to an existing install, refresh the chart index first and then upgrade:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

`kubernetes-agent` in `oneuptime-agent` is the release name and namespace every command here, the docs and the OneUptime dashboard use. If you installed with other names (older versions of this README and the docs used `oneuptime-agent` in `oneuptime-kubernetes-agent`), use yours; `helm list -A | grep kubernetes-agent` shows them. Skip `helm repo update` and Helm may resolve an older chart, which does not know `aiAgent` and fails with `Additional property aiAgent is not allowed`.

Good to know:

- **Self-hosted OneUptime: upgrade the server first.** The agent needs a OneUptime server of this chart's version or newer. On an older server it logs that the server has no Kubernetes AI agent API and keeps retrying every few minutes. (The chart's eBPF tracer also wants a current server — see [Upgrading](#upgrading).)
- **Not connecting?** The agent's log says why — whether a refusal clears on its own (while a previous agent pod, or the in-cluster Runner it replaces, is still shutting down) or what you need to change: `kubectl logs -n oneuptime-agent -l component=ai-agent --tail=100`. An ingestion key with a **Pinned Service Name** cannot register the agent; give the chart a key without one.
- **It is not a OneUptime Runner.** It never appears on the Runners page, never gets a Kubernetes credential, and never runs runbooks or Bash/SSH steps: it uses its own ServiceAccount only. It is also not related to the "AI Agent" retired in OneUptime 12.
- **Egress proxy?** Set `HTTPS_PROXY` and `NO_PROXY` with `aiAgent.extraEnv`.
- **Private registry or mirror?** Set `aiAgent.image.repository` (and `aiAgent.imagePullSecrets`).

### What OneUptime AI may do: `aiAgent.investigation` and `aiAgent.fixes`

What OneUptime AI may do on the cluster is set here, in the chart, and the cluster's **AI → Agent** page shows it read-only — its **Change** button shows these commands for the option you pick:

- `aiAgent.investigation` — `true`: AI runs read-only `kubectl` (`get`, `describe`, `logs`, `events`, `top`) while it investigates an incident or alert on the cluster. `false`: it still investigates, with the data OneUptime already has.
- `aiAgent.fixes` — what AI does when it finds a fix: `off`, `ask-for-approval`, `automatic` or `bypass-approval` (below). Every level but `off` grants the agent the write RBAC described below; `off` grants none.

The agent reports both to OneUptime, which applies them to the cluster and refuses a change made anywhere else (the AI → Agent page, the API, Terraform). Both are unset in `values.yaml` on purpose: a release that sets neither lets the agent use its defaults (investigation on; fixes `ask-for-approval` with the deprecated `aiAgent.remediation.enabled`, else `off`), and OneUptime applies those only to a cluster whose settings nobody chose on its AI → Agent page — settings chosen there stay as they are until you set them here.

### Let OneUptime AI fix what it finds (optional)

Pick how fixes run and, recommended, only the namespaces AI may change:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true \
  --set aiAgent.investigation=true \
  --set aiAgent.fixes=ask-for-approval \
  --set "aiAgent.remediation.namespaces={web,api}" \
  --set aiAgent.remediation.nodeOperations=false
```

Or cluster-wide:

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true \
  --set aiAgent.investigation=true \
  --set aiAgent.fixes=ask-for-approval \
  --set-json 'aiAgent.remediation.namespaces=[]'
```

To turn fixes off again, upgrade with `--set aiAgent.fixes=off`: the write RBAC is removed and the agent refuses every write.

Every namespace you list must already exist. The chart creates one RoleBinding in each and never creates a namespace, so a missing one fails the whole install or upgrade — the collector's workloads included — with `namespaces "api" not found`: create it first, or take it off the list. Take a namespace off the list before you delete it; if it is already gone, drop it from the list on the next upgrade. Leaving the flag out of an upgrade keeps the list stored on the release. To go back to the cluster-wide binding, pass `--set-json 'aiAgent.remediation.namespaces=[]'` (Helm 3.10+) — not `={}`, which Helm reads as one empty name and the chart's schema rejects. The scoped command above also turns node operations off; set `aiAgent.remediation.nodeOperations=true` to let AI cordon, drain or taint nodes (always with a human approving).

How fixes run is set with `aiAgent.fixes`:

- **off**: AI investigates but proposes no fixes.
- **ask-for-approval**: OneUptime AI composes the exact `kubectl` plan (for example `kubectl rollout restart deployment/web -n web`) and a human approves it with one click on the incident.
- **automatic**: safe changes run on their own; a riskier change never does. When the round could only find riskier fixes, it ends by proposing exactly those for one-click approval. When it also ran a safe fix, the riskier one stays in the analysis and is proposed only if verification shows the safe fix did not recover the signal — by the follow-up round, which asks. Allowlist a riskier command's exact shape on the AI → Agent page and it runs on its own too. A round proposes its plan for approval instead of running it when the hourly circuit breaker trips, or while another unattended OneUptime AI round is still changing or verifying a fix on the same cluster.
- **bypass-approval**: AI does not ask. Every change the policy allows, riskier ones included, runs on its own, follow-up rounds included — except what needs a human in every mode (below). A round also asks for approval instead of running when the hourly circuit breaker trips (or cannot be checked), when another unattended OneUptime AI round is still changing or verifying a fix on the same cluster (an alert and an incident of one monitor are the usual case), and when it follows a fix whose rollback did not complete. The incident says why.

A **safe** change touches exactly one named object: `rollout restart/undo/pause/resume`, `scale` (to anything but 0), deleting a named pod, `cordon`/`uncordon`, and `label`/`annotate` on one named pod, Deployment, StatefulSet, DaemonSet, ReplicaSet, Job or CronJob with an ordinary key (not a reserved one such as `*.kubernetes.io/…` or `*.k8s.io/…`). Everything else the policy allows is **riskier**: the same verbs on a bare kind, several objects, a selector or `--all`; `scale` to 0; deleting a job; `taint`; `drain`; `patch`; `set image/env/resources`; `create`; deleting with `--force`; and labels or annotations on any other kind or with a reserved key.

In every mode, bypass-approval included, a write in **kube-system**, **kube-public** or **kube-node-lease** always needs a human; so do a `drain`, a `taint` and a `patch` of a node, because draining a node evicts pods in every namespace — those three and the agent's own included — and a `NoExecute` taint evicts them too, whether `kubectl taint` or a node `patch` sets it; and the agent never changes anything in its own namespace, outside `aiAgent.remediation.namespaces`, or on a node with `aiAgent.remediation.nodeOperations=false` — OneUptime reads that scope from what the agent reports and refuses such a fix when it is proposed or approved, so it never reaches the agent as a failed fix. A custom resource is judged by the namespace it is written in, even one named like a built-in kind (`nodes.example.com`). No allowlist entry makes any of these run on its own. An allowlist entry is matched word by word: `*` stands for exactly one word (an image, a name), never for extra objects, flags or a second `-n`, and every flag the command uses must be written out in the entry. An entry must spell out its verb (and the subcommand of `rollout`, `set` or `create`) and be more than one word after the optional leading `kubectl`; one that is not, such as `scale` or `kubectl *`, is refused when you save it. The allowlist is kept in OneUptime, on the AI → Agent page: only a Project Owner, a Project Admin or someone with **Edit AI Rule** may add to it, and anyone who can edit the cluster may remove from it.

Two layers bound what the agent can do, and they do different jobs:

- **The command policy** — evaluated by the server and re-checked by the agent before it spawns `kubectl` — refuses some commands outright, in every mode and even with a human approving them: `exec`, `attach`, `cp`, `port-forward`, `proxy`, `debug`, `run`, `edit`, `apply`, `replace`, `diff`, kubectl plugins and any verb not on its list, any file input or file-reading output format (`-f`, `-k`, `-o jsonpath-file=…`, `-o go-template-file=…`, `-o custom-columns-file=…`, `--template`, or a bare `-o jsonpath` with no inline template), credential, impersonation (`--as`, `--as-group`, `--as-uid`, `--as-user-extra`), cluster-selection, `--kuberc`, raw-API and verbose-logging flags, Secret objects in any verb (OneUptime AI never reads, changes, deletes or creates a Secret — `create secret`, `create token` and `set env --resolve` included), anything that grants RBAC (`create role`, `clusterrole`, `rolebinding` or `clusterrolebinding`, `set subject`), `certificate approve`, `set serviceaccount`, `create deployment`, `create cronjob` or `create job` with `--image` (`create job --from=cronjob/…` stays a riskier change), `expose --overrides` or `--override-type` (the override can make kubectl create a Job, a ClusterRoleBinding or any other kind of object instead of a Service), a `patch` body that is not JSON (kubectl would read it as YAML, whose tags can spell a field no check sees), patches that change a pod template's ServiceAccount, volumes or security settings (host ports, the user-namespace opt-out `hostUsers` and the runtime class `runtimeClassName` included), patches that replace a whole part of a pod template instead of setting fields in it (a strategic-merge `$patch: replace`, a merge patch that sets a whole `containers` list, or a JSON patch that replaces or removes the pod spec), a JSON patch that uses `copy` or `move` to put something into a container or a pod template's metadata (the patch does not say what it puts there), a patch that replaces or removes all the labels of a Namespace at once (which would drop its Pod Security Admission labels), a label or annotation on Namespace objects picked by `--all` or a selector instead of by name, any write — `patch`, `label`, `annotate`, `set` — to RBAC objects, CustomResourceDefinitions, APIServices, admission webhook configurations or admission policies, writes across `--all-namespaces`, `delete --all`, and deleting namespaces, nodes, volumes, CRDs or cluster roles. Flags are parsed the way kubectl parses them — combined short flags are split so `-As` is caught, `--cascade`/`--dry-run`/`--validate` never swallow the next word, and only `-n`/`--namespace`, `--request-timeout` and `--match-server-version` may precede the verb (or the subcommand of `rollout`/`set`/`create`/`auth`/`cluster-info`/`top`) — so a denied flag or kind cannot hide behind another. The agent ships its own pinned kubectl (v1.38.0) and turns kuberc off, so a kuberc file cannot rewrite a command after the policy has checked it.
- **The RBAC in this chart.** Read-only mode grants only get/list/watch (plus pod logs and the access reviews `kubectl auth can-i` needs), cluster-wide. `aiAgent.fixes` (any level but `off`) adds a separate role with patch/update on Deployments, StatefulSets, DaemonSets, ReplicaSets and their scale subresource, Jobs, CronJobs, Pods and HPAs; create on Jobs (`create job --from=cronjob/…`) and HPAs; and delete on **Pods and Jobs only**. With `aiAgent.remediation.nodeOperations` (on unless you turn it off) a third role adds patch on nodes and create on `pods/eviction` for cordon, uncordon, taint and drain; with it off, that role is not rendered and the chart tells the agent (`ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS=false`), which refuses cordon, uncordon, drain, taint and label/annotate/patch on a node before it spawns `kubectl` — and OneUptime, which the agent tells, refuses such a fix already when it is proposed or approved. No role grants secrets, `pods/exec`, `pods/attach`, `pods/portforward`, `nodes/proxy`, ServiceAccount tokens, impersonation, CRDs, RBAC writes or wildcards, so a plan that deletes any other kind (a Deployment, say), or labels a Service, is refused by the API server with `Forbidden` even after a human approves it. The layers are not copies of each other: to RBAC, `kubectl apply` on an existing Deployment, `edit`, `replace`, `--all-namespaces` writes and `delete --all` are ordinary patch, update and delete calls, and only the policy stops them.

### What the write access amounts to

Be clear-eyed about the remediation role: **patch/update on workloads, pods and CronJobs, and create on Jobs, in a namespace is equivalent to running any image as any ServiceAccount in that namespace and reading its Secrets.** A pod template can name any image, any ServiceAccount and any Secret volume, and RBAC has no "patch, but not the pod template" verb — that no rule names `pods/exec` or secrets does not change it. That is why the policy refuses changing which ServiceAccount, security settings, volumes, command or Secret wiring a pod runs with (pod-template security patches, patches that replace the pod spec or a whole `containers` list, `set serviceaccount`, `create … --image`, `expose --overrides`, non-JSON patch bodies), why protected namespaces always need a human, and why `aiAgent.remediation.namespaces` exists. The policy does **not** refuse changing an image: `set image`, or a patch of an image field, is a riskier change. The new image runs as the workload's own ServiceAccount, with its Secrets, and a human approves it — unless the cluster bypasses approvals or its allowlist names the command, in which case it runs on its own.

With `aiAgent.remediation.namespaces` empty, the remediation role is bound with a ClusterRoleBinding, so RBAC allows those writes in **every** namespace, including kube-system, kube-public, kube-node-lease and the agent's own. RBAC cannot leave namespaces out of a ClusterRoleBinding: there, the policy (never without a human in the three system namespaces) and the agent (never its own namespace) hold the line, not RBAC. List namespaces and the chart binds the role with one RoleBinding in each and nowhere else, and tells the agent the list (`ONEUPTIME_KUBECTL_WRITE_NAMESPACES`) so it refuses a write elsewhere before spawning `kubectl`; the agent reports the list, and OneUptime refuses such a write already when it is proposed or approved. The release's own namespace cannot be listed, and every listed namespace must already exist (see above). Node operations are cluster-wide by nature — a drain evicts pods in every namespace — so they stay in their own role, and a drain, a taint or a patch of a node always needs a human.

### `aiAgent.*` values

`investigation`, `fixes`, `remediation.*` and `extraEnv` are not set in `values.yaml` on purpose: the defaults below apply only when neither they nor the older `aiAccess` values are set, so a release that stored `aiAccess` keeps its settings until you set the matching `aiAgent` key, and a cluster whose AI settings were chosen on its AI → Agent page keeps them until you set `investigation` or `fixes` (see [Upgrading](#upgrading)).

| `aiAgent.*` | Default | What it does |
| --- | --- | --- |
| `enabled` | `false` | Run the Kubernetes AI agent with read-only RBAC and connect it to this cluster. Every install command in this README sets `true`, and `profile=full` turns it on too. `false` removes it. |
| `investigation` | unset (`true`) | Whether OneUptime AI runs read-only `kubectl` while it investigates. Shown read-only on the cluster's AI → Agent page. |
| `fixes` | unset (`off`) | `off`, `ask-for-approval`, `automatic` or `bypass-approval`. Every level but `off` grants the write verbs OneUptime AI's fixes use. Shown read-only on the cluster's AI → Agent page. |
| `remediation.enabled` | `false` | Deprecated by `fixes`, and read only while `fixes` is unset: grants the write verbs, and the agent's default fixes are then `ask-for-approval`. The agent refuses writes locally without write access. |
| `remediation.namespaces` | `[]` | Bind the write role only in these namespaces (one RoleBinding each); a write elsewhere is refused when it is proposed or approved, and by the agent. Each must already exist, or the install or upgrade fails. Empty binds it cluster-wide; `--set-json 'aiAgent.remediation.namespaces=[]'` resets a stored list. |
| `remediation.nodeOperations` | `true` | With `remediation.enabled`, also grant cordon/uncordon/taint/drain, cluster-wide. `false` grants no node RBAC and tells the agent to refuse node operations; they are then refused when proposed or approved too. |
| `image.repository` / `image.tag` | `oneuptime/agent` / chart release (`release` from source) | The agent image. A published chart runs its own release tag so the agent stays on the same release as the chart and server; pin a version to override it, or point `repository` at a mirror. |
| `image.pullPolicy` | `Always` for `release`, `IfNotPresent` for a pinned tag | Leave empty for that default. `Always` keeps a node's cached agent — and its policy re-check — from outliving an upgrade. |
| `imagePullSecrets` | `[]` | Pull secrets (`[{name: …}]`) for a private registry or mirror. |
| `resources` | `25m` / `32Mi` → `250m` / `128Mi` | The agent idles between commands. |
| `extraEnv` | `[]` | Extra `EnvVar` objects for the agent container — e.g. `HTTPS_PROXY` / `NO_PROXY` when the cluster reaches OneUptime through an egress proxy. Names the chart sets itself (`ONEUPTIME_URL`, `ONEUPTIME_API_KEY`, `ONEUPTIME_KUBERNETES_CLUSTER_NAME`, `ONEUPTIME_KUBECTL_ALLOW_WRITES`, `ONEUPTIME_KUBECTL_WRITE_NAMESPACES`, `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS`, `ONEUPTIME_AI_AGENT_POD_NAMESPACE`, `ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`, …) fail the render instead of silently replacing the chart's value. `--set-json 'aiAgent.extraEnv=[]'` clears a list carried over from `aiAccess.extraEnv` (`--set` passes `[]` as a string, which the schema rejects). |

## Keep the ingestion key in a Secret

`--set oneuptime.ingestionKey` (or legacy `--set oneuptime.apiKey`) stores the key in the release's values, which Helm keeps with every revision. To keep it out of them, create a Secret in the release's namespace with the key under `api-key`, and name it in `oneuptime.existingSecretName` instead:

```bash
kubectl create namespace oneuptime-agent
kubectl create secret generic oneuptime-ingestion-key \
  --namespace oneuptime-agent \
  --from-literal=api-key=<YOUR_INGESTION_KEY>

helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.existingSecretName=oneuptime-ingestion-key \
  --set clusterName=<A_UNIQUE_NAME_FOR_THIS_CLUSTER>
```

Every agent workload then reads the key from that Secret, and the chart creates no Secret of its own. Set `oneuptime.ingestionKey` (or legacy `oneuptime.apiKey`) or `oneuptime.existingSecretName`, not both: the chart refuses the two together. The Secret can come from anywhere that writes one, such as the External Secrets Operator or the Secrets Store CSI driver. On Amazon EKS, the agent is also an [EKS add-on](https://oneuptime.com/docs/telemetry/kubernetes-agent#install-as-an-amazon-eks-add-on), which reads its key this way.

## Tuning resources (CPU & memory)

Every component the agent ships has its own `resources` block in [`values.yaml`](./values.yaml) with conservative defaults — small enough to fit on a modest node, large enough to handle a few hundred pods. Tune them up for larger clusters or heavier workloads.

### Defaults

| Component | values key | Requests (cpu / mem) | Limits (cpu / mem) | Enabled |
| --- | --- | --- | --- | --- |
| Metrics & events collector (Deployment) | `deployment.resources` | `200m` / `1Gi` | `1000m` / `4Gi` | always on |
| Pod log collector — DaemonSet | `logs.resources` | `50m` / `256Mi` | `200m` / `512Mi` | when `logs.mode: daemonset` |
| Pod log tailer — API mode | `logs.api.resources` | `50m` / `64Mi` | `500m` / `256Mi` | when `logs.mode: api` |
| eBPF auto-instrumentation (DaemonSet) | `ebpf.resources` | `100m` / `512Mi` | `2000m` / `2Gi` | opt-in (`ebpf.enabled=true`, or `profile=full`), except on the `gke-autopilot`, `eks-fargate` and `openshift-restricted` presets |
| Continuous profiler (DaemonSet) | `profiling.resources` | `200m` / `512Mi` | `2000m` / `2Gi` | opt-in (`profiling.enabled=true`) |
| Bundled kube-state-metrics (Deployment) | `kubeStateMetrics.resources` | `50m` / `128Mi` | `200m` / `256Mi` | opt-in (`kubeStateMetrics.enabled=true`) |
| Cost allocation poller (Deployment) | `cost.agent.resources` | `25m` / `32Mi` | `200m` / `128Mi` | opt-in: `cost.enabled=true` on any preset; `cost.enabled=auto` or `profile=full` except on the `gke-autopilot` and `eks-fargate` presets |
| Bundled OpenCost engine (Deployment) | `cost.opencost.resources` | `50m` / `128Mi` | `500m` / `1Gi` | while cost runs, unless `cost.engine.url` is set (to `auto` or a URL) |
| Bundled cost Prometheus (Deployment) | `cost.prometheus.resources` | `50m` / `256Mi` | `500m` / `1Gi` | while cost runs, unless `cost.engine.url` is set (to `auto` or a URL) |
| Kubernetes AI agent (Deployment) | `aiAgent.resources` | `25m` / `32Mi` | `250m` / `128Mi` | opt-in (`aiAgent.enabled=true`, which every install command in this README sets, or `profile=full`) |

CPU is in cores (`500m` = half a core). Memory is in bytes (`Mi` = mebibytes, `Gi` = gibibytes). These map straight to the standard Kubernetes [resource requests and limits](https://kubernetes.io/docs/concepts/configuration/manage-resources-containers/) on the underlying pods.

### Override with `--set`

For one or two changes at install or upgrade time:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<NAME> \
  --set deployment.resources.requests.cpu=500m \
  --set deployment.resources.requests.memory=2Gi \
  --set deployment.resources.limits.cpu=2000m \
  --set deployment.resources.limits.memory=8Gi \
  --set ebpf.resources.limits.memory=2Gi
```

### Override with a values file (recommended for many overrides)

Create a `my-values.yaml` containing only the keys you want to change:

```yaml
# my-values.yaml
deployment:
  resources:
    requests:
      cpu: 500m
      memory: 2Gi
    limits:
      cpu: 2000m
      memory: 8Gi

ebpf:
  resources:
    requests:
      cpu: 200m
      memory: 512Mi
    limits:
      cpu: 1500m
      memory: 2Gi

logs:
  resources:
    limits:
      cpu: 500m
      memory: 512Mi
```

Apply it with `-f`:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<NAME> \
  -f my-values.yaml
```

> **Already installed?** Use `helm upgrade kubernetes-agent oneuptime/kubernetes-agent --namespace oneuptime-agent --reset-then-reuse-values -f my-values.yaml` to apply new resource values without losing your existing settings. Don't use plain `--reuse-values` — see [Upgrading](#upgrading) for why.

### Recommended sizing

Pick the tier closest to your cluster as a starting point, then watch `kubectl top pod -n oneuptime-agent` and adjust.

| Tier | Cluster size | Notes |
| --- | --- | --- |
| **Small** | ≤ 10 nodes, ≤ 200 pods | Dev, staging, homelab. Tighten defaults to free node capacity. |
| **Medium** | 10–50 nodes, 200–1 000 pods | Chart defaults already target this tier — no override file needed. |
| **Large** | 50–200 nodes, 1 000–5 000 pods | Add headroom for the metrics collector and per-node DaemonSets. |
| **Extra-large** | 200+ nodes, 5 000+ pods | Scale the metrics collector and shard the API-mode log tailer. |

#### Small (≤ 10 nodes)

```yaml
# small.yaml
deployment:
  resources:
    requests:
      cpu: 100m
      memory: 512Mi
    limits:
      cpu: 500m
      memory: 2Gi

ebpf:
  resources:
    requests:
      cpu: 50m
      memory: 128Mi
    limits:
      cpu: 500m
      memory: 512Mi

logs:
  resources:
    requests:
      cpu: 25m
      memory: 64Mi
    limits:
      cpu: 100m
      memory: 128Mi
```

#### Medium (10–50 nodes)

Chart defaults are sized for this tier — no override file needed. See the [defaults table](#defaults).

#### Large (50–200 nodes)

```yaml
# large.yaml
deployment:
  resources:
    requests:
      cpu: 500m
      memory: 2Gi
    limits:
      cpu: 2000m
      memory: 8Gi

ebpf:
  resources:
    requests:
      cpu: 200m
      memory: 512Mi
    limits:
      cpu: 1500m
      memory: 2Gi

logs:
  resources:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      cpu: 500m
      memory: 512Mi

# Only if you've enabled kube-state-metrics
kubeStateMetrics:
  resources:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      cpu: 500m
      memory: 512Mi

# Only if you've enabled continuous profiling
profiling:
  resources:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: 3000m
      memory: 3Gi
```

#### Extra-large (200+ nodes)

```yaml
# xl.yaml
deployment:
  resources:
    requests:
      cpu: 1000m
      memory: 4Gi
    limits:
      cpu: 4000m
      memory: 16Gi

ebpf:
  resources:
    requests:
      cpu: 300m
      memory: 1Gi
    limits:
      cpu: 2000m
      memory: 3Gi

logs:
  resources:
    requests:
      cpu: 200m
      memory: 512Mi
    limits:
      cpu: 1000m
      memory: 1Gi
  # Only relevant in API mode: the log tailers share the pods among them
  api:
    replicas: 4

# Only if you've enabled kube-state-metrics
kubeStateMetrics:
  resources:
    requests:
      cpu: 200m
      memory: 512Mi
    limits:
      cpu: 1000m
      memory: 1Gi

# Only if you've enabled continuous profiling
profiling:
  resources:
    requests:
      cpu: 1000m
      memory: 2Gi
    limits:
      cpu: 4000m
      memory: 4Gi
```

Apply any of these with `-f`:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<NAME> \
  -f large.yaml
```

> These are conservative starting points. Real usage depends on pod density per node, request volume (for eBPF), and how many distinct process types are running. After install, watch `kubectl top pod -n oneuptime-agent` for ~24 hours and set limits to roughly 1.5× observed peak.

### When to tune

- **Large clusters (1000+ pods):** raise `deployment.resources.limits.memory` first — the metrics collector batches every series in memory, and an OOM there leaves gaps in your dashboards. `2–8Gi` is typical for production.
- **eBPF DaemonSet restarting or throttled:** raise `ebpf.resources.limits`. Confirm with `kubectl top pod -n oneuptime-agent` and check the OBI pod's restart count.
- **API-mode log tailer falling behind:** run more of them with `--set logs.api.replicas=2` (or more). They share the pods among them, so each line is still sent once; one tailer reads a few thousand containers. Only raise per-pod limits if one is still saturated with its share.
- **Profiling on dense nodes:** raise `profiling.resources.limits`. Flame-graph stack unwinding is the heaviest workload the agent runs.
- **Bundled kube-state-metrics on large clusters:** scale `kubeStateMetrics.resources` with object count — KSM holds the whole cluster state in memory.

After installing or upgrading, run `kubectl top pod -n oneuptime-agent` to see actual CPU/memory usage versus your limits and adjust from there.

## Configuration reference

### Required

| Key | Description |
| --- | --- |
| `oneuptime.url` | URL of your OneUptime instance (e.g. `https://oneuptime.com`). |
| `oneuptime.ingestionKey` | Telemetry ingestion key, sent as the `x-oneuptime-token` header. Create one at **Project Settings → Telemetry & APM → Ingestion Keys** — a project API key does not work here. Legacy alias: `oneuptime.apiKey` (deprecated, still supported). |
| `oneuptime.existingSecretName` | Instead of `oneuptime.ingestionKey`: the name of a Secret in the release's namespace that holds the ingestion key under `api-key`. The chart then creates no Secret of its own. See [Keep the ingestion key in a Secret](#keep-the-ingestion-key-in-a-secret). |
| `clusterName` | Unique name for this cluster. Stamped as `k8s.cluster.name` on every record. |

### Common

| Key | Default | Description |
| --- | --- | --- |
| `preset` | `""` *(→ `standard`)* | `standard`, `gke-autopilot`, `eks-fargate`, `openshift`, or `openshift-restricted`. See table above. |
| `profile` | `""` | `full` turns on the eBPF auto-instrumentation (where the preset allows privileged pods), cost monitoring (except on the `gke-autopilot` and `eks-fargate` presets) and the Kubernetes AI agent, whatever their own `enabled` values say. `""` (or `lightweight`) leaves each to its own `enabled` value. |
| `namespaceFilters.rules` | Exclude `kube-system` from `podLogs` and `ebpfDiscovery` | Scoped namespace rules. Patterns match the full namespace name and support `*`; any include rule creates an allowlist for its scope, and exclude rules always win. |
| `namespaceFilters.rules[].action` | — | `include` or `exclude`. |
| `namespaceFilters.rules[].namespaces` | — | Namespace names or patterns such as `team-*`. |
| `namespaceFilters.rules[].scopes` | — | One or more of `podLogs`, `ebpfDiscovery`, `metrics`, or `traces`. `podLogs` and `ebpfDiscovery` filter at source; the other scopes filter after metadata enrichment. |
| `filters.logs.minSeverity` | `""` | Drop **pod log** records below this severity: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR`, `FATAL`. Empty keeps everything. Applies in both log modes. Does **not** filter Kubernetes events or resource specs — a low-volume, high-value signal the agent always sends (a Warning event as `WARN`, the rest as `INFO`); thin them out with Drop Filters in OneUptime. A stderr line with no recognisable level has no severity (Unspecified) and is kept; in `api` mode, every line with no recognisable level is kept (the Kubernetes API cannot tell stdout from stderr). |
| `filters.metrics.exclude` | `[]` | Metric names to drop, across every receiver. Applied on top of `include`, so exclude wins. |
| `filters.metrics.include` | `[]` | When non-empty, **only** these metric names are sent. A forgotten name silently removes the monitors built on it — prefer `exclude`. |
| `filters.metrics.matchType` | `strict` | How `filters.metrics.*` entries match: `strict` (exact name) or `regexp` (RE2, **unanchored**, no lookahead). An invalid pattern makes the collector fail to start — a CrashLoopBackOff that stops logs too, not just metrics. Helm cannot validate it; test before rollout. |
| `sampling.traces.percentage` | `100` | Percentage of traces to **keep**, 0-100. Hash-based on the trace ID, so whole traces are kept or dropped together — you get fewer traces, not broken ones. Does **not** touch eBPF RED metrics (they ride the metrics pipeline), so rate/error/latency stay exact. **Does** scale down span-derived monitors — Traces (Span Count) and Exceptions (Exception Count) see proportionally less, so retune their thresholds. `0` keeps **none** — it is a rate, not an off switch; use `ebpf.enabled=false` to stop collecting traces. Only applies when `ebpf.enabled`. Fractions need `--set-json` or a values file (`--set` reads `0.5` as a string) and floor out at `0.01` — smaller values quantise to zero and drop everything. |
| `sampling.traces.hashSeed` | `22` | Seed for the trace-ID hash. Collectors that must agree on which traces to keep need a matching `hashSeed` **and** `percentage` — the defaults already match, so multi-cluster traces survive whole. Change only to deliberately decorrelate two sampling tiers. |
| `logs.enabled` | `true` | Turn pod log collection on or off. Metrics are unaffected — the node collector keeps running for the kubelet's metrics (and cAdvisor's and the host metrics, when they are on) and just stops reading pod logs. |
| `logs.mode` | `""` *(derived from `preset`)* | Advanced override — `daemonset`, `api`, or `disabled`. Explicit value always wins over the preset. |
| `logs.pollInterval` | `1s` | How often the node collector looks for new lines in the pod log files and the audit log (`daemonset` mode). Each look opens and fingerprints every file it reads; the collector's own default, `200ms`, opened each of a node's pod log files five times a second, while lines wait up to 10s in the batch anyway. A positive duration such as `500ms` or `2s`; `""` keeps `1s`. |
| `logs.windowsPods.enabled` | `false` | Hybrid mode for mixed-OS clusters: run the API log tailer alongside the DaemonSet, restricted to pods on Windows nodes (which the Linux-only DaemonSet cannot reach). Linux pods keep node-local file tailing; no log line ships twice. Only meaningful in `daemonset` log mode. |
| `logs.extraOperators` | `[]` | Collector (stanza) operators of your own, for a log format the agent does not read: they run on every pod log line after it is put back together and its pod and stream are read, and before the agent reads its level. Write a level to `attributes.severity_text`, as a word the agent reads (`ERROR`, `warn`, `critical`, ...), and the agent reads it first; hand a line on to `severity-router`. The chart checks each operator at install time, against what the collector of `image.tag` refuses (type, the settings it needs, fields, ids, outputs, regexes, the strings of its expressions), and refuses one that sets the severity itself or a router that would drop lines. `daemonset` log mode only: refused with the API log tailer. `values.yaml` has a worked example. |
| `ebpf.enabled` | `false` | Auto-capture HTTP/gRPC traces from every pod via OpenTelemetry eBPF Instrumentation. Off by default; `true` or `profile=full` turns it on. Off on the `gke-autopilot`, `eks-fargate` and `openshift-restricted` presets, whatever it says. See section below. |
| `profiling.enabled` | `false` | Continuous CPU flame graphs via OpenTelemetry eBPF Profiler — separate DaemonSet, samples stacks at 19Hz, no SDK needed. Off by default; opt in for more telemetry. Off on the `gke-autopilot`, `eks-fargate` and `openshift-restricted` presets, whatever it says. |
| `hostMetrics.enabled` | `false` | Per-node OS metrics (disk I/O, filesystem inodes, NIC errors, paging, load average) via the OTel `hostmetrics` receiver. Each series carries the collecting node's `k8s.node.name`, so it breaks down per node. Off by default: no OneUptime page or monitor template reads them, they are about 380 data points a scrape on a 32-vCPU node, and they mount the node's root filesystem, `/proc` and `/sys` into the node collector. Older charts collected them by default. Off on the presets without `hostPath` (`gke-autopilot`, `eks-fargate`, `openshift-restricted`), whatever it says. |
| `auditLogs.enabled` | `false` | Tail `/var/log/kubernetes/audit.log` from the host. Self-managed clusters only — managed K8s routes audit logs to a cloud sink. |
| `csi.enabled` | `false` | Scrape Prometheus metrics from CSI (storage) driver pods. |
| `csi.metricsAllowlist` | `["(.*_)?csi_.*"]` | The metrics the CSI scrape keeps, each a regular expression for a whole metric name. The default keeps the ones whose names say `csi_` (the CSI sidecars' operation times and failures, a driver's own such as `aws_ebs_csi_*`) and drops the Go runtime and process series every driver pod serves too. `[]` keeps every metric. |
| `serviceMesh.istio.metricsAllowlist` | *(what the Service Mesh page charts)* | The metrics kept of each `istio-proxy` sidecar, each a regular expression for a whole metric name: `istio_requests_total`, the request duration's buckets, sum and count, the request and response sizes' sums and counts, the four `istio_tcp_*` counters and the five `envoy_cluster_upstream_*` ones the page charts. A sidecar serves hundreds of series, and every meshed pod has one. Add a name to keep it too, or set `[]` to keep every metric. |
| `serviceMesh.linkerd.metricsAllowlist` | *(what the Service Mesh page charts)* | The metrics kept of each `linkerd-proxy`, the same way: `request_total`, `response_total`, the response latency's buckets, sum and count, and the five `tcp_*` metrics the page charts. |
| `serviceMesh.istio.scrapeInterval` | `30s` | How often each Istio sidecar is scraped. |
| `serviceMesh.linkerd.scrapeInterval` | `30s` | How often each Linkerd proxy is scraped. |
| `coreDns.enabled` | `false` | Scrape Prometheus metrics from CoreDNS (`kube-dns` Service by default). |
| `resourceSpecs.enabled` | `true` | Pull full K8s object specs (labels, env vars, status) for the dashboard. |
| `resourceSpecs.watch` | `true` | Watch RBAC, ServiceAccounts, NetworkPolicies and PersistentVolumes instead of pulling them every `resourceSpecs.interval`: a change is sent as it happens, a deleted object leaves the inventory at once, and each of them is pulled again every `resourceSpecs.watchResyncInterval`. Pods, workloads, Jobs, CronJobs, namespaces, claims, nodes, autoscalers and OpenShift's objects stay on the interval, as their health is judged by how long ago they were seen. On a self-hosted OneUptime, upgrade the server first: an older one drops a watched object's row between two resyncs. `false` pulls them all every interval. |
| `resourceSpecs.watchResyncInterval` | `1h` | How often the watched specs are pulled again, in hours, minutes and seconds (`1h`, `90m`, `3600s`), `24h` at most. OneUptime keeps a watched object's row for three of these intervals after it was last sent. |
| `resourceSpecs.compliance` | `true` | Read RBAC (Roles, ClusterRoles and their bindings), ServiceAccounts and NetworkPolicies, read-only and never a Secret, to score the cluster against the CIS Kubernetes Benchmark on its Compliance page. Grants the agent `get`, `list` and `watch` on those objects. `false` leaves the benchmark's RBAC, service account and NetworkPolicy controls "Not evaluated"; the Pod Security Standards are scored from the pods either way. Needs collector 0.125.0 or later. |
| `controlPlane.enabled` | `false` | Scrape etcd / api-server / scheduler / controller-manager, each at the endpoints in its own list (`controlPlane.<component>.endpoints`). The API server defaults to its in-cluster address, `https://kubernetes.default.svc:443/metrics`; etcd, the scheduler and the controller manager run on the control-plane nodes, so they have no default (the agent's pod has no host network) and are scraped once you list addresses it can reach. An `http://` endpoint is scraped in plain HTTP (etcd's metrics port, 2381), and `controlPlane.etcd.clientCertSecret` names a Secret (`ca.crt`, `tls.crt`, `tls.key`) with the client certificate etcd's HTTPS port asks for. Self-managed clusters only — managed offerings typically don't expose these endpoints. On the OpenShift presets there is nothing to list: see below. |
| `kubeletstats.utilizationMetrics.enabled` | `true` | Saturation metrics — container & pod CPU/memory as a percentage of request and limit. No extra scrape; derived from data the kubelet already returns. The Pod CPU / Memory Saturating Container Limit monitors read them. A container with no limit (or request) gets none of these series, and a pod only when every container in it has one. |
| `kubeletstats.volumeMetrics.enabled` | `true` | Disk usage of the volumes that hold data (`k8s.volume.capacity`, `k8s.volume.available`, `k8s.volume.inodes`, `k8s.volume.inodes.free`): claims, generic ephemeral ones too, emptyDirs and hostPaths, each persistent volume claim's named by `k8s.persistentvolumeclaim.name`. Powers the used, free and capacity figures on the Persistent Volume Claims and Persistent Volumes pages, a nearly full claim under the cluster's Needs attention, and the PVC Almost Full monitor template. A pod's configMap, secret and downwardAPI volumes and its projected service account tokens (`kube-api-access-*`, and the EKS, Azure Workload Identity, Istio and Linkerd tokens) are dropped on the node: their capacity says nothing about any disk. A few series per volume per pod — bounded for most clusters, heavier on stateful workloads with thousands of PVCs. |
| `kubeletstats.nodesProxy` | `auto` | Whether the agent's ClusterRole grants `nodes/proxy`, for `kubeletstats` to read each node's pod list from its kubelet (`/pods`): each container's ID, each volume's claim, and the requests and limits the utilization metrics divide by. A kubelet that refuses the list gets nothing sent from its node. A kubelet from Kubernetes 1.33 on lets it read the list with `nodes/pods`, which the ClusterRole always grants; an older one asks for `nodes/proxy`, which reaches the whole kubelet API (running commands in the node's containers included) and fails CIS Kubernetes Benchmark 5.1.10, as the cluster's Compliance page says. `auto` grants it while the cluster runs Kubernetes older than 1.36, as Helm reads its version: a kubelet may be up to three minor versions older than the API server, so only from 1.36 is every kubelet 1.33 or later. `false` never grants it (once every node runs 1.33 or later); `true` always does (kubelets with `KubeletFineGrainedAuthz` switched off). |
| `cadvisor.enabled` | `false` | Scrape this node's kubelet `/metrics/cadvisor` endpoint for CFS throttling and OOM kill counters that `kubeletstats` doesn't translate. An allowlist drops everything except 3 metrics at the receiver. Off by default: no OneUptime page or monitor template reads them, and every scrape has the kubelet render its whole cAdvisor exposition (hundreds of series per container) for the node collector to parse. Older charts scraped it by default. |
| `kubeStateMetrics.enabled` | `false` | Pull cluster-state metrics (pod phases, scheduling status, container waiting reasons, resource quotas) from kube-state-metrics. `mode: bundled` (default) deploys a small KSM Deployment for you; `mode: external` scrapes an existing KSM via `endpoint`. |
| `cost.enabled` | `false` | Kubernetes cost monitoring, off by default. `auto` (or `profile=full`) turns it on, except on the `gke-autopilot` and `eks-fargate` presets, which bill every pod by its requests and which OpenCost cannot price by node; `true` turns it on on any preset. It bundles the OpenCost engine plus a minimal dedicated Prometheus (about 150m CPU and 450Mi of memory requested with the cost agent), polls per-workload cost allocations, and scrapes the engine's price metrics. Cloud list prices on AWS, Azure and Google Cloud need no credentials; elsewhere OpenCost uses its default rates, or yours in `cost.opencost.customPricing`, and the cluster's Costs page and overview say which. Already run Kubecost/OpenCost? The cost agent reads it instead of the bundled engine (`cost.engine.preferExisting`); set `cost.engine.url: auto` to stop bundling one. Powers the cluster's cost overview and Costs pages, the `oneuptime.kubernetes.cost.*` metrics and the Kubernetes Cost dashboard template in OneUptime. On an air-gapped cluster, mirror `cost.opencost.image`, `cost.prometheus.image` and `cost.agent.image` too, or leave it off. |
| `cost.engine.url` | `""` | Which cost engine prices the cluster. Empty bundles OpenCost and the Prometheus it needs. `auto` bundles nothing: the cost agent finds the OpenCost or Kubecost the cluster runs, in any namespace, through the Kubernetes API (Kubecost first; one that does not answer, needs a sign-in or answers for several clusters is passed over), and the collector scrapes that engine's price metrics where the agent finds them (see `cost.metrics.endpoint`). A URL (`http://` or `https://`) bundles nothing and reads that engine; any of its Services will do, e.g. `http://kubecost-cost-analyzer.kubecost.svc.cluster.local:9090` (Kubecost 2), `http://kubecost-frontend.kubecost.svc.cluster.local:9090` (Kubecost 3) or `http://opencost.opencost.svc.cluster.local:9003`. The chart cannot look for an engine itself: Helm's `lookup` sees nothing under `helm template`, Argo CD or a dry run. |
| `cost.engine.preferExisting` | `true` | With the bundled engine: the cost agent reads the cluster's own OpenCost or Kubecost instead when it runs one and answers, looking when it starts and hourly, and the cluster's overview says the bundled engine is not needed. The price metrics the collector scrapes follow the engine the agent reads, so the Kubernetes Cost dashboard and the Costs pages show one engine's prices. `false` always reads the bundled engine, as does a rate card in `cost.opencost.customPricing`. The agent never stops the bundled engine itself (it writes nothing to the cluster, a GitOps tool would scale it back, and it is the fallback, warm only while it runs): stop it with `--set cost.engine.url=auto`, and with Kubecost 3, which reads no Prometheus, add `--set cost.engine.prometheusUrl=<a Prometheus that scrapes cAdvisor>` or keep it, since memory right-sizing reads its peaks from the bundled Prometheus. `--set cost.engine.url=""` bundles it again. |
| `cost.engine.prometheusUrl` | `""` | Prometheus the cost agent reads per-container memory **peaks** from, which right-sizing recommendations need and the Allocation API cannot supply — engines report averages, and an hourly mean hides the burst that OOMKills a container. Empty: the bundled Prometheus for the bundled engine, and for the cluster's own engine (`cost.engine.url` `auto` or a URL, or the one `preferExisting` reads) the Prometheus that engine reads, which the agent finds at run time — OpenCost's `PROMETHEUS_SERVER_ENDPOINT`, or the Prometheus Kubecost 2 bundles — and uses once it answers for this cluster's cAdvisor memory series. Kubecost 3 reads no Prometheus: the bundled one stands in when the chart runs it, and otherwise the agent's `/healthz` (and `troubleshoot.sh`) says why there are no peaks. Set it to name a Prometheus yourself, whatever the engine. Without one, CPU recommendations still work (they come from stored hourly averages) and memory ones are unavailable. A Prometheus outage never blocks spend collection. |
| `cost.engine.prometheusCadvisorJob` | `""` | Prometheus job label of the cAdvisor scrape. Empty: read off the Prometheus in use — `kubernetes-nodes-cadvisor` when it has it (the bundled one, Kubecost's and the community chart's), `kubelet` in kube-prometheus-stack's. Set it when that Prometheus scrapes cAdvisor under more than one job. |
| `cost.metrics.endpoint` | `""` | Where the collector scrapes the cost engine's price metrics (`node_total_hourly_cost`, `pv_hourly_cost` and the rest) for the Kubernetes Cost dashboard and Metric Explorer. Empty: wherever the engine the cost agent reads serves them — the bundled OpenCost's `/metrics` until the agent reads the cluster's own engine instead (`cost.engine.preferExisting`), then that engine's, and with `cost.engine.url` set to `auto` or a URL, that engine's. The bundled OpenCost the agent always reads (`preferExisting: false`, or a rate card) is scraped where the chart puts it. A Kubecost frontend and OpenCost's UI answer `/metrics` with their web page, so the agent tries the engine's `/metrics`, then the `/model/metrics` a frontend proxies (Kubecost 2, OpenCost's UI), then the finops agent in the engine's namespace (Kubecost 3), takes the first with price series, and the collector asks it for that address (Prometheus `http_sd`). Until it finds one nothing is scraped, and its `/healthz` and `troubleshoot.sh` say why. Set a URL to name the endpoint yourself, e.g. for a Kubecost 3 behind an ingress. |
| `cost.prometheus.cadvisorMetricsAllowlist` | the eight cAdvisor families OpenCost queries | The cAdvisor series the bundled Prometheus keeps, as regular expressions the whole name must match. cAdvisor exports some sixty families per container and nothing else reads this Prometheus, so the rest are dropped at scrape, which keeps its memory down. Empty keeps every series. |
| `cost.prometheus.nodesProxy` | `auto` | How the bundled Prometheus reads each node's cAdvisor. From the node's own kubelet (`https://<node>:10250/metrics/cadvisor`), which authorizes it as `nodes/metrics`; or through the API server's node proxy, which needs `nodes/proxy` and so fails CIS Kubernetes Benchmark 5.1.10. `auto` reads through the API server on the `eks-fargate` preset only, where no pod reaches a node's kubelet, and from the kubelet everywhere else. `true` reads through the API server: where the network keeps pods from the nodes' port 10250, or on an EKS cluster that runs some of its pods on Fargate, whose usage is read no other way (the kubelet path leaves Fargate nodes out). `false` reads from the kubelet. |
| `cost.prometheus.retention` | `7d` | History the bundled cost TSDB keeps. Spend alone needs only a couple of days, but right-sizing reads memory peaks back over a multi-day lookback and a window older than retention yields no peak at all. Note `cost.prometheus.persistence.enabled` is `false` by default, so a pod restart still discards this history. |
| `aiAgent.enabled` | `false` | The Kubernetes AI agent: lets OneUptime AI run read-only `kubectl` on this cluster while it investigates incidents and alerts. Off unless set: every install command in this README sets `true`, and `profile=full` turns it on too. See [Kubernetes AI agent](#kubernetes-ai-agent-ai-investigations-and-fixes) for write access and every `aiAgent.*` value. |

To stop duplicate pod logs from application teams that ship logs directly,
while retaining their traces, service map, and metrics:

```yaml
namespaceFilters:
  rules:
    - action: exclude
      namespaces: [kube-system]
      scopes: [podLogs, ebpfDiscovery]
    - action: exclude
      namespaces: [team-a, "team-b-*"]
      scopes: [podLogs]
```

To skip single pods rather than a namespace, annotate their pod template
`oneuptime.com/pod-logs: "false"`. The agent then leaves their stdout and
stderr alone in both log modes (the node collector drops their records
before they leave the node; the log tailer opens no stream), and keeps their
eBPF traces, metrics and Kubernetes events. Only the value `"false"` counts.
The OneUptime chart annotates its own pods this way while
`openTelemetryExporter` sends their logs (`openTelemetryExporter.skipAgentPodLogs`).

```yaml
spec:
  template:
    metadata:
      annotations:
        oneuptime.com/pod-logs: "false"
```

### Continuous profiling (`profiling.*`) — off by default

A separate DaemonSet runs the [`otelcol-ebpf-profiler`](https://github.com/open-telemetry/opentelemetry-ebpf-profiler) distribution — the same OTel project that produces the OBI auto-instrumentation, with a different build of the collector that bundles the [OpenTelemetry eBPF Profiler receiver](https://github.com/open-telemetry/opentelemetry-ebpf-profiler). It samples stacks at 19Hz across every supported runtime (Go, Java, .NET, Python, Ruby, Node, PHP, Perl, C/C++, Rust) and ships OTLP profiles directly to OneUptime (the in-cluster collector has no profiles pipeline, so they do not go through it).

Profiling is **off by default** — it's heavier than the OBI auto-instrumentation (more CPU per node, larger memory footprint) and not every cluster wants always-on flame graphs. Enable it when you want richer telemetry:

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<NAME> \
  --set profiling.enabled=true
```

When `ebpf.enabled` is also on, the profiler correlates samples with OBI's trace context via the shared bpffs map, so each span gets its own flame graph linkable from the trace view. Since v0.14 OBI only keeps that map filled when asked, so the chart sets `OTEL_EBPF_BPF_POPULATE_TRACE_CONTEXT=true` on the eBPF DaemonSet whenever `profiling.enabled` and `profiling.obiProcessContext` are both on. Filling it costs instrumented apps a little on every async context switch (on Node.js, a hook on every callback); set `profiling.obiProcessContext=false` if you want flame graphs without the per-span link.

Profiling needs nodes whose `hostPID` is the kernel's root PID namespace, as any VM or bare-metal node's is. The profiler looks a sample's process up by its root-namespace PID in the node's `/proc` and has no PID-namespace translation, so on nodes that are themselves containers (KinD, k3d, container-based Docker Desktop nodes) it attributes samples to the wrong processes and almost no sample links to a span.

| Key | Default | Description |
| --- | --- | --- |
| `profiling.enabled` | `false` | Master switch. Off by default — opt in for continuous CPU flame graphs. Same kernel and privileged-pod requirements as `ebpf.*`, so the `gke-autopilot`, `eks-fargate` and `openshift-restricted` presets leave it off. |
| `profiling.image.tag` | `0.152.0` | `otel/opentelemetry-collector-ebpf-profiler` image tag. |
| `profiling.samplesPerSecond` | `19` | Sampling frequency. Higher = more detail + more CPU. |
| `profiling.offCpuThreshold` | `0` | (0–1] enables off-CPU profiling at the given sampling probability — diagnoses lock contention and blocking I/O. Off by default. |
| `profiling.tracers` | `""` *(all)* | Comma-separated list of language tracers to load. Narrow to e.g. `"go,python"` if you don't care about the others. |
| `profiling.obiProcessContext` | `true` | Correlate samples with OBI's trace context. With `profiling.enabled`, also asks OBI to keep that context filled (`OTEL_EBPF_BPF_POPULATE_TRACE_CONTEXT=true`), which OBI v0.14+ otherwise skips. Has no effect when `ebpf.enabled` is false. |

### Node benchmark (`compliance.nodeBenchmark.*`) — off by default

A cluster's **Compliance** page scores the CIS Kubernetes Benchmark's policy controls from what the Kubernetes API shows (`resourceSpecs.compliance`). The rest of the benchmark, the API server's, controller manager's, scheduler's, etcd's and kubelet's flags and the permissions of their files, can only be read on the nodes. With `compliance.nodeBenchmark.enabled`, [kube-bench](https://github.com/aquasecurity/kube-bench) reads them there on a schedule, and the page scores them as part of the CIS benchmark: each control passing or failing, by node, with the accept and turn-off switches every control has.

**What it costs.** Read this before you turn it on:

- **Root, with the node's process namespace.** Each run starts a pod that runs as root (UID 0) with `hostPID: true`, which kube-bench needs to read the kubelet's and the control plane's command lines from the node's `/proc`. It is not privileged, drops every Linux capability but `DAC_OVERRIDE` (so root can read past a file's mode: a drop-in directory without the search bit, a file of etcd's), forbids privilege escalation and runs on a read-only root filesystem with the runtime's default seccomp profile.
- **Read-only mounts of the node's Kubernetes directories.** `/etc/kubernetes`, which on a control plane node holds the cluster's CA key, its other private keys and `admin.conf`; `/var/lib/kubelet`, which holds the kubelet's configuration beside every pod's mounted volumes on that node, Secrets and service account tokens among them; `/etc/systemd`; and, by platform, `/lib/systemd` (the generic benchmark), `/home/kubernetes` (GKE) or `/etc/default` (AKS). On a control plane node the generic benchmark adds etcd's data directory and the node's `/etc/passwd` and `/etc/group`, for the owners it checks. Every one is read-only.
- **A third-party image.** kube-bench is Aqua Security's, not OneUptime's: you trust it with that access for the seconds a run takes. The chart pins a version (`compliance.nodeBenchmark.image.tag`); pin it by digest (`image.digest`) and mirror it to your own registry (`image.repository`) to run exactly the image you reviewed. Air-gapped clusters mirror it like the agent's other images.
- **What limits it.** Its service account is bound to no role and mounts no token, so a run can't reach the Kubernetes API. A NetworkPolicy keeps its pods off the network, ingress and egress, where the network plugin enforces NetworkPolicies. It sends OneUptime nothing of its own: it writes each check's number and result, never the benchmark's text, as its container's termination message, which the pod's status carries and the agent's resource snapshots already send (`resourceSpecs`). Its pods exist for a run and the last run's results; none runs between runs.

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set compliance.nodeBenchmark.enabled=true
```

The first run is at the schedule's next time (every six hours by default). To run it now:

```bash
kubectl create job --from=cronjob/kubernetes-agent-kube-bench-workers kube-bench-now -n oneuptime-agent
```

**Which benchmark, on which nodes.** One pod runs in each node group (`nodeGroups`, by default one on any worker) and, where the cluster runs its own control plane, one on a control plane node. kube-bench checks what runs on its node itself: the API server's, controller manager's and scheduler's controls only where they run, and etcd's only where etcd does, so an external etcd is never failed. Nodes configured alike need one run between them, so list a node group per set of them (an EKS node group, a GKE or AKS node pool) with the `nodeSelector`, `affinity` and `tolerations` that put it there.

| Platform | `benchmark` (`auto` picks) | Scored | Stays unknown |
| --- | --- | --- | --- |
| Self-managed (kubeadm, kind, Kubespray and the like) | `cis-1.12`, the generic CIS benchmark | Sections 1 to 4: control plane files, API server, controller manager, scheduler, etcd, worker node files, kubelet, kube-proxy | The controls kube-bench marks manual, which need a person's review |
| EKS | `eks-1.8.0`, the CIS Amazon EKS Benchmark | Its worker node section: the kubelet's files and configuration | The control plane: the API server's, controller manager's, scheduler's and etcd's flags and files are AWS's, and no pod reaches them. The benchmark's control plane logging and managed services sections, which read AWS's API |
| GKE | `gke-1.9.0`, the CIS GKE Benchmark | Its worker node files | The control plane, which is Google's, and the benchmark's managed services section, which reads Google Cloud's API |
| AKS | `aks-1.8` (set it: AKS's version names no provider) | Its worker node section: the kubelet's files and configuration | The control plane, which is Microsoft's, and the benchmark's managed services section, which reads Azure's API |
| GKE Autopilot, EKS Fargate, `openshift-restricted` | Left out | | No pod there may read the node's files or share its processes |
| OpenShift | Left out | | OpenShift's benchmark reads the cluster through `oc` with a cluster reader's rights; OpenShift's Compliance Operator scores it |
| k3s, RKE2 | Left out by `auto` | | Their components' flags live in the node's journal and in Rancher's own paths; `cis-1.12` runs the generic benchmark anyway |

`auto` reads EKS and GKE off the cluster's Kubernetes version (`v1.32.4-eks-…`, `v1.33.2-gke.…`), as Helm reads it from the API server at `helm install` and `helm upgrade`. A cluster that ran the generic benchmark on EKS, GKE or AKS says on its Compliance page which `benchmark` to set.

| Key | Default | Description |
| --- | --- | --- |
| `compliance.nodeBenchmark.enabled` | `false` | Run kube-bench on the nodes. Left out on `gke-autopilot`, `eks-fargate` and the OpenShift presets, and with `resourceSpecs.enabled: false`, which carries its results. |
| `compliance.nodeBenchmark.schedule` | `37 */6 * * *` | When it runs, as a CronJob schedule. |
| `compliance.nodeBenchmark.timeZone` | `""` | The IANA time zone the schedule is read in; empty for the controller manager's, UTC on most clusters. |
| `compliance.nodeBenchmark.benchmark` | `auto` | `auto`, `cis-1.12`, `cis-1.11`, `eks-1.8.0`, `gke-1.9.0` or `aks-1.8`. |
| `compliance.nodeBenchmark.controlPlane` | `auto` | Also run on a control plane node. `auto` does unless the benchmark is EKS's, GKE's or AKS's. |
| `compliance.nodeBenchmark.nodeGroups` | `[{name: workers}]` | One pod in each group each run. Each has a `name` (lowercase letters, digits and hyphens, at most 20), and optional `nodeSelector`, `affinity` and `tolerations`. A group with neither `nodeSelector` nor `affinity` prefers a worker node, and runs on the control plane node of a one-node cluster. |
| `compliance.nodeBenchmark.image.repository` | `docker.io/aquasec/kube-bench` | Where the image comes from; a mirror on an air-gapped cluster. |
| `compliance.nodeBenchmark.image.tag` | `v0.16.0` | The kube-bench version, which ships the benchmarks above. |
| `compliance.nodeBenchmark.image.digest` | `""` | A `sha256:` digest, which wins over the tag. |
| `compliance.nodeBenchmark.resources` | 50m/64Mi, 500m/256Mi | Requests and limits; a run takes seconds. |
| `compliance.nodeBenchmark.activeDeadlineSeconds` | `600` | A run that takes longer is stopped. |

### Other data collection knobs

- **`hostMetrics.*`** — host-level OS metrics from the OTel `hostmetrics` receiver, scraped inside the log-collector DaemonSet (no extra pods). Fills the gaps that `kubeletstats` doesn't cover. Every `system.*` series is stamped with the collecting node's `k8s.node.name`, so it groups per node like the `kubeletstats` node metrics; `hostMetrics.collectionInterval` (default `30s`) is the lever if the row volume is more than you need. Off by default (`hostMetrics.enabled: true` turns it on): no OneUptime page or built-in monitor template reads a node's `system.*` metrics, and a Kubernetes node is not listed under Hosts. Turned on, `system.cpu.time` is kept per CPU and state, as older charts sent it, so charts and monitors built on it read the same.
- **`kubeletstats.utilizationMetrics.*`** / **`kubeletstats.volumeMetrics.*`** — opt-in metric groups in the existing `kubeletstats` receiver. The first enables 8 derived saturation series (CPU/memory as % of request & limit) for containers and pods, which the Pod CPU / Memory Saturating Container Limit monitors read; the second adds the disk usage of the volumes that hold data, named by their persistent volume claim, which the Persistent Volume Claims pages, the cluster's Needs attention and the PVC Almost Full monitor read (configMap, secret, downwardAPI and projected token volumes are dropped on the node). Both run inside the existing DaemonSet — no extra pods, no extra scrapes. Separately, and with no flag, the chart always enables `k8s.node.cpu.usage` and `k8s.pod.cpu.usage` (CPU in use, in cores), which `kubeletstats` also leaves off by default. The High Node CPU Utilization monitor divides `k8s.node.cpu.usage` by the node's allocatable CPU and never fires without it. They add one series per node and one per pod, with no extra scrape. Drop them with `filters.metrics.exclude` if you really don't want them.
- **`cadvisor.*`** — scrapes the kubelet's `/metrics/cadvisor` endpoint from each node's DaemonSet pod for the container metrics `kubeletstats` doesn't translate: CFS throttling counters (`container_cpu_cfs_throttled_seconds_total`, `container_cpu_cfs_periods_total`) and OOM kill events (`container_oom_events_total`). A relabel allowlist keeps only those three series so cardinality stays bounded. No built-in monitor template reads them; they are for your own charts and metric monitors. Off by default (`cadvisor.enabled: true` turns it on): the allowlist bounds what is kept, not what the scrape costs, since the kubelet still renders, and the node collector still parses, every container's cAdvisor metrics on each scrape.
- **`kubeStateMetrics.*`** — pulls cluster-state metrics from kube-state-metrics: pod phases (Pending / Terminating), pod scheduling status (`kube_pod_status_scheduled`, for pods that fail to schedule), container waiting reasons (CrashLoopBackOff, ImagePullBackOff), and resource quota usage. Off by default because the `bundled` mode adds a small KSM Deployment to the chart's footprint. If you already run KSM in the cluster, set `kubeStateMetrics.mode: external` and `kubeStateMetrics.endpoint: <url>` to scrape that instead. The URL is scraped where it points: `https://` over TLS, and a path other than `/metrics` at that path. A URL with credentials, a query string or a fragment is refused when the chart renders, since a scrape job cannot carry them. An https endpoint needs a certificate from a public CA; there is no setting yet to trust a private CA, skip verification or send credentials. A relabel allowlist forwards only the metric families it names (KSM exports ~100 by default): each entry is a regular expression the whole metric name must match, so `kube_pod_status` keeps nothing and `kube_pod_status_.*` keeps every `kube_pod_status_*` metric. No built-in monitor template reads them; they are for your own charts and metric monitors.
- **`auditLogs.*`** — Kubernetes API audit logs. Off by default because most managed K8s platforms don't expose them as files. Enable on self-managed clusters where you set `--audit-log-path`.
- **`csi.*`** — auto-discovers pods labeled `app=csi-driver` (or `app.kubernetes.io/component=csi-driver`) and scrapes their `metrics` port. Most cloud-provider CSI drivers fit this convention.
- **`coreDns.*`** — scrapes the cluster's CoreDNS service on `:9153/metrics`. Surfaces DNS query rate, latency, cache hit rate, and error counts — a common P99 latency culprit.

### eBPF auto-instrumentation (`ebpf.*`) — off by default

With `ebpf.enabled=true` (or `profile=full`), the agent runs a DaemonSet with [OpenTelemetry eBPF Instrumentation (OBI)](https://opentelemetry.io/docs/zero-code/obi/) on every node. OBI loads eBPF programs into the kernel to capture HTTP/HTTPS, gRPC, and SQL/Redis calls from any process — Go, .NET, Java, Node.js, Python, Ruby, or Rust — with no code changes, no SDK, and no sidecar. Captured traffic is exported as OTLP traces (and request/latency metrics) directly to OneUptime, where it appears under **Telemetry → Traces** and the service map.

Requirements:

- **Linux kernel 5.8+** with BTF. This is the default on Debian 11+, Ubuntu 20.10+, Fedora 34+, and RHEL/Stream 9+. Kernel 4.18+ works on RHEL-family distros with vendor backports. `ebpf.contextPropagation`, on by default, has **no** additional kernel floor — do not assume an older kernel makes it inert. See **Cross-service trace linking** below.
- The eBPF DaemonSet runs **privileged** (it has to, to load eBPF programs). GKE Autopilot and EKS Fargate refuse privileged pods, so the `gke-autopilot` and `eks-fargate` presets leave it out for you. On OpenShift, the `openshift` preset creates an SCC that lets only its pods run privileged, and `openshift-restricted` leaves it out. On any other cluster that blocks privileged pods, turn it off: `--set ebpf.enabled=false`.

Turn it on when you install, or add `--set ebpf.enabled=true` to the upgrade in [Upgrading](#upgrading):

```bash
helm install kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --create-namespace \
  --set oneuptime.url=https://oneuptime.com \
  --set oneuptime.ingestionKey=<YOUR_INGESTION_KEY> \
  --set clusterName=<NAME> \
  --set ebpf.enabled=true
```

Useful knobs:

| Key | Default | Description |
| --- | --- | --- |
| `ebpf.enabled` | `false` | Master switch: `true` (or `profile=full`) turns it on. |
| `ebpf.image.tag` | `v0.14.0` | OBI image tag. Pin to a known-good version; OBI is pre-1.0 so minor bumps may introduce changes (since v0.11 it refuses to start on an unknown metrics feature name). OBI before v0.14 cannot link Node.js 26+ requests to their calls; see [Every trace is a single span](#every-trace-is-a-single-span). |
| `ebpf.autoTargetExe` | `*` | Comma-separated globs of executable paths to auto-instrument. Narrow this (e.g. `*/python,*/java`) if you only want to track specific runtimes. |
| `ebpf.excludeExePaths` | (shells, kubelet, runc, containerd, otelcol, OBI itself, browsers, ClickHouse — see `values.yaml`) | Comma-separated globs to skip, so you don't see noise from cluster plumbing. |
| `ebpf.dropDatabaseServerSpans` | `true` | Drop the span OBI records inside a database server, which duplicates the caller's own span — see [What eBPF traces look like](#what-ebpf-traces-look-like). |
| `ebpf.dropUnlinkedDatabaseCalls` | `true` | Drop an app's database calls that belong to no trace (background work). A database only background work talks to is then not discovered from traces — see [What eBPF traces look like](#what-ebpf-traces-look-like). |
| `ebpf.dropDatabaseProxySpans` | `true` | Drop every eBPF database span of a database proxy or connection pooler (PgBouncer and the like, see `ebpf.databaseProxyNames`), server and client alike. A proxy passes each statement on under the server span `ebpf.dropDatabaseServerSpans` drops, so otherwise every passed-on statement arrives as a one-span trace pointing at a missing parent. The app's own client span still carries the statement and its latency, and database metrics are unaffected. `false` keeps the proxy's hop instead, exempting its server spans from `ebpf.dropDatabaseServerSpans`. |
| `ebpf.databaseProxyNames` | `[pgbouncer, pgcat, pgdog, odyssey, pgpool, supavisor, connection-pooler, proxysql, maxscale, mysqlrouter, mysql-router, vtgate, mongos, twemproxy, nutcracker, predixy]` | What counts as a database proxy: a process whose container, service name, or Deployment / StatefulSet / DaemonSet name contains one of these as a word, case-insensitively (`pgbouncer` matches `oneuptime-pgbouncer`, not `mypgbouncer`). Add your own pooler's name; `[]` turns proxy detection off. |
| `ebpf.dropUnlinkedClientCalls` | `false` | Drop an app's other calls that belong to no trace — HTTP, gRPC and the like made by background work, and calls OBI could not place in their request's trace; never database, messaging or GenAI calls (MCP included). Off by default, and only `true` turns it on: a call that OBI linked a same-node request under is the root of that trace, which then loses its root, the service map then counts only calls made inside requests, and a service's overview only the spans left — see [What eBPF traces look like](#what-ebpf-traces-look-like). With `ebpf.contextPropagation` on, a request on any node (an SDK-instrumented service's too) can hang under such a call: expect more traces without a root. |
| `ebpf.dropNodeInspectorMetrics` | `true` | Drop the `http.server.*` request metrics OBI v0.14 records for its own Node.js agent injection: routes `/json/list`, `/json/version` and `/*` (status 101) on port 9229 — see [What eBPF traces look like](#what-ebpf-traces-look-like). Metrics carry no client address, so an app's own `GET /json/list` or `/json/version` on port 9229, and its own WebSocket upgrades there that OBI names `/*`, lose their datapoints too. It matches OBI's default route naming: with another `ebpf.routes.unmatched`, or an `ebpf.routes.patterns` entry that matches those paths, some or all of them are kept. Span metrics (`ebpf.features.spanMetrics`) are not filtered. |
| `ebpf.nodejs.enabled` | `true` | OBI's Node.js agent, which links a Node.js request's outgoing HTTP/SQL/Redis calls to it. It is injected through the Node inspector (SIGUSR1; loopback-only `127.0.0.1:9229`, open for about a second), so each Node.js app logs `Debugger listening on ws://127.0.0.1:9229/…` and `Debugger attached.` once when OBI finds it. OBI v0.14 also records the injection as requests to that app (`GET /json/list` and `GET /*`, from 127.0.0.1 to port 9229): OneUptime drops those traces on ingest (a self-hosted server once it runs this chart's version or newer), and the agent's collector drops their `http.server.*` request metrics (`ebpf.dropNodeInspectorMetrics`); OBI's span metrics still count them. Turn off if policy forbids that; Node.js spans then stay unlinked. Route templates do not depend on it: OBI reads them from the app's files either way. |
| `ebpf.excludeOtelInstrumentedServices` | `true` | OBI's default: stop exporting eBPF telemetry for a process once it sees that process export OTLP itself, so an SDK-instrumented app is not traced twice. Set `false` if those SDKs report to a different project or backend and you want eBPF traces for them here too. |
| `ebpf.routes.patterns` | `[]` | Route templates (e.g. `/api/items/{id}`) that name HTTP spans for frameworks OBI cannot harvest routes from. |
| `ebpf.routes.unmatched` | `""` (OBI's `heuristic`) | Route for a path no pattern matches: `heuristic`, `low-cardinality`, `wildcard`, `path` (unbounded cardinality) or `unset`. |
| `ebpf.routes.disabledHarvesters` | `["nodejs"]` | Languages OBI does not harvest route templates for: any of `dotnet`, `go`, `java`, `nodejs`, `php`, `python`, `ruby`. Harvesting holds up tracing each new process, one process at a time, for up to `harvestTimeout`. Node.js is skipped by default: its harvester regex-scans every source file of the app and runs out of time on large apps, which after an agent restart left a node's Node.js apps untraced for minutes. `[]` harvests every language. |
| `ebpf.routes.harvestTimeout` | `""` (OBI's `10s`) | How long OBI waits for one process's routes before it traces the process without them, e.g. `2s`. A harvest that runs out of time goes on scanning in the background. |
| `ebpf.extraSpanAttributes` | `[]` | Span attributes to add to the ones the chart always exports — see [What eBPF traces look like](#what-ebpf-traces-look-like). E.g. `http.request.body.size` and `http.response.body.size` (sent by default before OBI v0.14), `obi.http.response.observed`, or `db.query.text` (the raw query, which can carry personal data). `*` is ignored. |
| `ebpf.serviceNameLabels` | `[]` (OBI's order) | Pod labels OBI names a service after, first one set wins. OBI's order puts `app.kubernetes.io/instance` first, which Helm sets to the release name on every pod of a release, subcharts included, so every component of an umbrella release shares one service. `["app.kubernetes.io/name", "app.kubernetes.io/instance"]` names services after the component. Changing it renames the services it applies to. |
| `ebpf.bufferSizes.postgres`, `.mysql`, `.mssql` | `0` | Bytes of each database request (and, separately, each response) OBI copies to read it. `0` keeps OBI's small fixed capture: `db.query.text` stops at about 250 characters, and a long statement sent with bound parameters can get no span at all. `4096` covers most ORM statements; a buffer costs agent CPU and memory in proportion to database traffic. At most 65535. |
| `ebpf.logLevel` | `info` | `debug`, `info`, `warn`, `error`. |
| `ebpf.printTraces` | `false` | Print spans to the OBI pod's stdout. Useful for confirming OBI is seeing traffic before checking the dashboard. |
| `ebpf.resources.*` | `100m / 512Mi` requests, `2000m / 2Gi` limits | Tune for cluster size. |

**Signal families** — all on by default, disable individually with `--set ebpf.features.<key>=false`:

| Key | Default | What it adds |
| --- | --- | --- |
| `ebpf.features.httpMetrics` | `true` | HTTP/gRPC RED metrics (request rate, latency, errors) per service. |
| `ebpf.features.spanMetrics` | `true` | Span call counter and duration histogram per service, span name, kind and status: `traces.span.metrics.calls`, `traces.span.metrics.duration` (seconds). Earlier charts named them `traces_spanmetrics_calls_total` and `traces_spanmetrics_latency` — see [Upgrading](#upgrading). |
| `ebpf.features.serviceGraph` | `true` | Caller → callee request edges; drives the service map view. |
| `ebpf.features.networkMetrics` | `true` | Pod-to-pod TCP/UDP byte and packet counters. |
| `ebpf.features.networkInterZoneMetrics` | `false` | Inter-zone variant of `networkMetrics` (doubles cardinality). |
| `ebpf.features.tcpStats` | `true` | Node-level TCP RTT, failed-connection, and retransmit counters. |

#### What eBPF traces look like

eBPF sees network calls, not your code, so an eBPF trace is built from the requests a process serves and the calls it makes while serving them:

- **A request and its calls are one trace.** A request into a service is the root span, named `<METHOD> <route>`; the HTTP, gRPC, SQL and Redis calls the service makes while handling it are its children. For Node.js that needs OBI's Node.js agent (`ebpf.nodejs.enabled`), because Node runs every request on one thread and the kernel alone cannot tell which request a call belongs to. Even then, calls that concurrent requests send down one shared connection — a Redis client usually pipelines everything over one — cannot always be told apart, so some of those are not placed in their request's trace.
- **Hops between services on different nodes are linked by `ebpf.contextPropagation`** (below, on by default), which carries the trace context across inside the request. With it off they are separate traces, unless an OpenTelemetry SDK carries the context. When the caller and the callee run on the same node, OBI sees both ends of the connection and links them itself.
- **Work no request triggered has no request to belong to.** A queue worker polling Redis, a connection pool pinging, a cron job — each call is its own trace.
- **Database servers usually stand alone.** OBI records a span inside the database server for every command it receives, but database wire protocols carry no trace context: unless the caller runs on the same node (see above), that span is a trace of one, duplicating the client span the caller already recorded.

Those last two produce one-span traces named after a bare command — `set`, `evalsha`, `SELECT` — and on a busy cluster they are most of what OBI sends. The agent's collector drops them: the database server's own span, linked or not, since it always duplicates the caller's span — on the same node OBI links it under the call and every database call shows up twice (`ebpf.dropDatabaseServerSpans`) — and an app's call outside any trace, including calls OBI could not place in their request's trace (`ebpf.dropUnlinkedDatabaseCalls`). Both are on by default. An app's database calls inside a request trace are kept, spans your apps push from their own SDKs are never touched, and OBI's database metrics still count every command.

The second switch has a cost. OneUptime discovers databases, and draws them on the service map, from database client spans, so a database that only background work talks to (a worker's queue, a cron job's warehouse) is then no longer discovered from traces — an existing entry stops being seen and is eventually archived — and shows on the service map as a remote endpoint. Its metrics are unaffected. Set `ebpf.dropUnlinkedDatabaseCalls=false` to keep those spans, one-span traces included.

Background work makes HTTP and gRPC calls too — a worker querying ClickHouse over its HTTP interface, a controller renewing its Kubernetes lease, a monitor checking a website — and each of those is also a one-span trace, named after the bare request (`POST /`, `PUT /apis/*/...`). `ebpf.dropUnlinkedClientCalls=true` drops them: OBI's client spans with no parent, except database calls (the switch above decides about those), messaging calls (OneUptime's queue discovery reads them) and GenAI calls, MCP ones included (OneUptime's LLM costs and token counts come from them). A call made inside a request that OBI could not place in that request's trace looks the same, and is dropped too. It is off by default because the collector judges each span on its own, and these calls are not always alone. When the service a call went to runs on the same node and OBI traces it, OBI links the request that service handled under the call, so the call is the root of a whole trace — a cron job's call into your API and everything the API did for it. With `ebpf.contextPropagation` on, that happens on any node, and also when the service runs its own OpenTelemetry SDK, which reads the `traceparent` OBI injected. Dropping the call leaves that trace without its root: it no longer shows among the root spans in the Traces list, and the service map loses that traced edge (OBI's service graph metrics still draw it, without latency). On the cluster this was measured on, with `ebpf.contextPropagation` off, between one call in twenty and one in ten was such a root, depending on the hour — mostly probes calling the OneUptime API — and all of these calls together were about 2% of what OBI sent; with propagation on, more calls are roots. The service map reads the calls themselves as well: a service or endpoint that only background work calls is then drawn from OBI's service graph metrics alone (where an address outside the cluster that OBI knows only by IP is just `outgoing`), and an edge also seen inside requests counts only those calls. A service's overview counts its spans too: a worker, runner or probe whose spans are mostly these calls shows far fewer requests (none if it does nothing else), and its error rate and p95 latency then cover only the spans left. Failed calls are dropped like the others. OBI's `http.client.*` and `rpc.client.*` metrics and its service graph counters still count every call.

OBI also records its own Node.js agent injection (`ebpf.nodejs.enabled`). OBI v0.14 injects the agent through the app's inspector after it has started tracing the app, so its own requests — `GET /json/list` (after `GET /json/version` when the app was started with `--inspect`) and the WebSocket upgrade `GET /*`, from 127.0.0.1 to port 9229 — look like requests the app served: short traces on every Node.js app, once each time OBI or the app starts. OneUptime drops those traces on ingest. A self-hosted server does so once it runs this chart's version or newer; an older one shows them. The agent's collector drops their `http.server.*` request metrics (`ebpf.dropNodeInspectorMetrics`, on by default), which would otherwise list `/json/list`, `/json/version` and `/*` among the app's routes on port 9229. OBI's span metrics (`ebpf.features.spanMetrics`) are not filtered: they carry only the span name, not the port or the client, so each injection still counts one `GET /json/list` call (and a `GET /json/version` for an app started with `--inspect`) and adds the upgrade to the app's `GET /*` calls. Now and then the collector sends a request's `in queue` / `processing` sub-spans in a different export from the request itself, and those two spans are kept: they carry no attributes and are not a trace root, so the trace list does not show them.

Span names come from the wire: HTTP spans are `<METHOD> <route>`, where the route is the app's own template when OBI can harvest it and otherwise derived from the path, with id-like segments replaced by `*` (add `ebpf.routes.patterns` to name them yourself); SQL spans are `<OPERATION> <table>`; Redis spans are the command. OBI v0.14 harvests the route templates of Go (net/http, Gorilla mux, Gin), Java (Spring, JAX-RS), Node.js (Express, Fastify, Koa, NestJS, Next.js), Python (Django, FastAPI, Flask), Ruby (Rails), .NET (ASP.NET Core attribute routes) and PHP (Symfony, Laravel, Slim) apps. The chart skips Node.js (`ebpf.routes.disabledHarvesters`): its harvester reads every source file of the app before OBI starts tracing it and, on a large app, runs out its 10 s every time, so a Node.js route comes from the path or `ebpf.routes.patterns` unless you put Node.js back. Names like `worker.job ProcessTelemetry` or `OrderService.charge` exist only in code, and need an OpenTelemetry SDK.

Span attributes are OBI's defaults (`error.type`, `network.peer.address`, `db.query.summary`, `url.query`, `user_agent.original` and a few more) plus `service.peer.name`, which names the service a call went to and feeds the service map; OBI v0.14 made it opt-in, so the chart asks for it. OBI v0.14 also stopped sending `http.request.body.size` and `http.response.body.size` by default. Add those, or other opt-in attributes, with `ebpf.extraSpanAttributes`. `db.query.text` carries the raw SQL or Redis command, literal values included, so think before turning it on. OBI reads a statement from only the first 250 or so bytes of the request unless `ebpf.bufferSizes` says otherwise: set `postgres`, `mysql` or `mssql` there (4096 covers most ORM statements) to get whole statements. The chart never asks for every attribute (`*`), which would also export AI prompt and completion payloads.

**Cross-service trace linking** — **on by default:**

| Key | Default | Description |
| --- | --- | --- |
| `ebpf.contextPropagation` | `true` | OBI injects a W3C `traceparent` into outbound traffic so requests crossing service boundaries link into a single trace, on another node too, no SDK required. **On by default** — see the warning below for when to turn it off. Works on the same kernels as the rest of the agent; there is no version at which it is inert. A values file without the key counts as off. |
| `ebpf.contextPropagationMode` | `headers` | How OBI injects the `traceparent`; only read when `contextPropagation` is true. `headers` — HTTP/1.1 request headers; narrowest blast radius, but *not* packet-free (see below). `tcp` — a TCP option injected via Linux Traffic Control; covers non-HTTP and encrypted traffic, but is often stripped by middleboxes and must chain with other TC programs (Cilium, Calico). `all` — both; most coverage and most rewriting, and the TCP-option half can break service-mesh proxies (linkerd2-proxy, envoy) by corrupting bytes they validate. The legacy `ip` value was removed upstream and is rejected by this chart. |
| `ebpf.trackRequestHeaders` | `true` | Kernel-side header tracking so propagation works for plain HTTP servers (non-Go, non-TLS). Only effective when `contextPropagation` is true. |
| `ebpf.logToTraceCorrelation` | `false` | **Off by default — opt in.** OBI injects `trace_id` / `span_id` into **JSON-formatted** log lines from instrumented processes (existing fields preserved); the filelog DaemonSet lifts them onto the LogRecord so clicking a span in the trace view jumps to its logs. Plain-text logs pass through unchanged. Every line a matched process writes, JSON or not, then stands twice in the container's log file, once as zero bytes: see [Zero bytes in the containers' logs](#the-containers-logs-hold-lines-of-zero-bytes) below. **Do NOT enable** in clusters running LD_PRELOAD-based APM agents (Dynatrace OneAgent, New Relic, AppDynamics, Datadog, Instana) — the log enricher's in-process buffer rewrite races with those agents' `write()` wrappers and crashes the application (typically SIGSEGV / exit 139 in .NET). See [APM agent compatibility](#application-pods-crash-with-sigsegv-after-enabling-log-trace-correlation) below. |
| `ebpf.logEnricher.services` | `[{service: [{exe_path: "*"}]}]` | OBI GlobAttributes selector for which processes get the log enricher (only consulted when `logToTraceCorrelation: true`). Each entry can match by `exe_path`, `languages`, `k8s_pod_labels`, `k8s_pod_annotations`, `open_ports`, or `cmd_args`. Narrow this when enabling log enrichment alongside an APM agent — list only the workloads you want enriched (OBI's log_enricher does not support `exclude_services`). |
| `ebpf.logEnricher.plainText` | `false` | With `logToTraceCorrelation: true`, put trace ids on plain-text log lines too: OBI appends ` trace_id=… span_id=…` to every line of a non-JSON write, and the node collector lifts the ids onto the log record and strips them from its body. The line in the container's log file (what `kubectl logs` prints) keeps the annotation. |

> **⚠️ What context propagation does to your traffic.** Every mode rewrites traffic that is already in flight. For plaintext HTTP, OBI widens the outbound request buffer in place (`bpf_probe_write_user`) to fit the extra header; for TLS and raw TCP it appends a TCP option from a Traffic Control hook, rewriting the packet and its checksum. The kernel's byte accounting for that connection then has to be fixed up, and when that goes wrong the connection **desynchronizes** rather than merely losing a span. The reported symptom is transfers through an L7 proxy (nginx) hanging mid-body once the response grows past the point where the rewrite spans segments (~64KB), holding the connection open until it times out. Because the failure is per-connection and size-dependent it presents as an application or proxy bug, which makes it very expensive to trace back to the agent. If large transfers through your proxy stall after you install the agent, turn it off (see [Large HTTP responses hang mid-transfer](#large-http-responses-hang-mid-transfer-after-installing-the-agent)); do the same if a service mesh or an eBPF CNI starts failing pods (see [service mesh](#application-pods-fail-or-restart-after-enabling-the-agent-service-mesh)).
>
> **There is no kernel version at which this is safely inert — do not use kernel age to rule the agent out.** Kernel 5.17 buys `bpf_loop` for network-level header parsing, but below it OBI falls back to bounded-scan program variants and keeps rewriting traffic exactly the same way, logging an *info* line rather than an error. What actually decides whether injection happens is `CAP_SYS_ADMIN` plus the absence of kernel lockdown, and this DaemonSet runs privileged, so that gate is always open. (`tcp` and `all` additionally load Traffic Control programs, which is where `CAP_NET_ADMIN` comes in; `headers` loads none.) While propagation is on, assume traffic is being rewritten on every node regardless of kernel. Traces, RED metrics, and the service map all work without it — what you lose is the link from a call to the pod that answers it on another node (on one node OBI links the two ends itself), and OBI then reads no `traceparent` at all, not even one your app sends.
>
> Earlier charts shipped it off (and before that, on), and `helm upgrade --reuse-values` keeps the value of the chart a release came from — the notes after the upgrade name it. Don't go by version number — check your release's effective value directly:
>
> ```bash
> helm get values <release> -n oneuptime-agent -a | grep -A2 contextPropagation
> ```
>
> Take this chart's default with `--reset-then-reuse-values` (or `--set ebpf.contextPropagation=true`), or turn it off explicitly:
>
> ```bash
> helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
>   --namespace oneuptime-agent --reset-then-reuse-values \
>   --set ebpf.contextPropagation=false
> ```

### API-mode log tailer (only when `logs.mode: api`)

| Key | Default | Description |
| --- | --- | --- |
| `logs.api.image.repository` | `oneuptime/agent` | Image for the log tailer Deployment. |
| `logs.api.image.tag` | `""` (the tag `release`, which moves on with every OneUptime version) | Set a OneUptime version, such as `11.6.1`, to stay on it. |
| `logs.api.replicas` | `1` | How many log tailers share the pods among them. One handles a few thousand containers. Change the number with this setting, not with `kubectl scale`: each tailer is a Deployment of its own. |
| `logs.api.batchMaxRecords` | `500` | Flush after this many log records. |
| `logs.api.batchMaxMs` | `5000` | Flush after this many milliseconds. |
| `logs.api.exportMaxRetries` | `5` | Max OTLP export retries before dropping a batch. |
| `logs.api.sinceSecondsOnStart` | `10` | When a stream first connects, fetch the last N seconds of log buffer. |
| `logs.api.logLevel` | `info` | `debug`, `info`, `warn`, `error`. |

See [`values.yaml`](./values.yaml) for the exhaustive list, including service mesh (Istio / Linkerd) scraping, control plane endpoints, and resource request/limit tuning.

## Container restarts

The cluster collector sends two restart metrics for every container:

- `k8s.container.restarts`: the container status' `restartCount`, as the `k8s_cluster` receiver reports it, a running total for the pod (a gauge). For charts.
- `k8s.container.restarts.increase`: the restarts since the collector's previous sample of the same pod and container, sent with every sample. Their sum over a window is every restart in it, however far apart the samples are. OneUptime's **CrashLoopBackOff Detection** template sums it over 15 minutes.

The increase comes from a pipeline of its own, `metrics/restarts-increase` in `templates/configmap-deployment.yaml`, which `k8s_cluster` feeds as well as the `metrics` pipeline. It keeps `k8s.container.restarts` alone, renames it, takes `container.id` off its resource, makes the gauge a cumulative sum, and turns it into increases with `cumulative_to_delta` (`initial_value: drop`, `max_staleness: 2h`). A collector before 0.157.0 knows that processor only by its old name, `cumulativetodelta`, so the chart writes that name for one, as on the 0.96.0 that `helm upgrade --reuse-values` keeps. Then it hands them to the `metrics` pipeline through the `forward/restarts-increase` connector, which sends them with everything else the cluster reports. `container.id` has to come off: the kubelet runs every restart as a new container with a new ID, so a series keyed by it would never see its count move. What that means for the numbers:

- A crash-looping container is sampled at every interval, between its runs too: the receiver reports every container of every pod, waiting in `CrashLoopBackOff` or not.
- A container's first sample after the agent starts, and a new pod's first sample, send no increase. A pod recreated under a new name, or under the same name as a StatefulSet's is (it gets a new UID), starts a new count at 0 rather than reading as restarts.
- A sample whose count went down in the same pod (its node rebooted and the runtime lost its containers) sends no increase, and the next restart is counted from it.
- Init containers, sidecars declared as init containers among them, are not reported by the receiver, so their restarts are not counted. A pod held up by its init containers stays Pending, which **Pod Stuck in Pending** catches.
- The increase carries what `k8s.container.restarts` carries but `container.id`: the receiver's own attributes (namespace, pod and its UID, container, node, image), and the workload names the `metrics` pipeline's `k8sattributes` gives every container metric, found by the pod's UID: `k8s.deployment.name`, `k8s.replicaset.name`, `k8s.statefulset.name`, `k8s.daemonset.name`, `k8s.job.name` and `k8s.cronjob.name`, whichever the pod belongs to, and its `app` labels. So a monitor scoped to a workload, or grouped by one, gets its containers' restarts.
- The workload names are added after the conversion, so they are no part of the series a restart is counted in. They stay the same through every restart of a pod's containers, and a sample whose pod `k8sattributes` has not seen yet (a pod it learns of a moment after the receiver does) still counts its restarts, without the names. A pod of no workload (`kubectl run`) has its restarts counted with none.
- An agent from an older chart sends the increase without the workload names: a monitor scoped to a workload gets none of its restarts until the agent is upgraded.
- `filters.metrics` applies to it under its own name: an allowlist in `filters.metrics.include` must list `k8s.container.restarts.increase`, or the template gets no data.

Before collector 0.108.0, `convert_gauge_to_sum` is a datapoint function; from 0.108.0 it is a metric one (and only that from 0.113.0). So the chart writes it in the context the collector it renders for (`image.tag`) has; 0.96.0 is what an upgrade with `--reuse-values` keeps.

## Job failures

The cluster collector sends two failure metrics for every Job:

- `k8s.job.failed_pods`: the Job status' `failed`, as the `k8s_cluster` receiver reports it, a running count of the Job's failed pods that only grows for the Job's life (a gauge). For charts.
- `k8s.job.failed_pods.increase`: the Job's pods that failed since the collector's previous sample of the same Job, sent with every sample. Their sum over a window is every failure in it, however far apart the samples are. OneUptime's **Job Failures** template sums it over 15 minutes.

The receiver reports `k8s.job.failed_pods` on the Job's own resource, keyed by `k8s.job.uid`, which stays the same for the Job's life, so the increase needs no pipeline of its own: the `metrics` pipeline's first two processors make it, beside the count. `transform/job-failures-increase` copies `k8s.job.failed_pods` and makes the copy's gauge a cumulative sum, and `cumulative_to_delta/job-failures-increase` (`cumulativetodelta/job-failures-increase` before collector 0.157.0) turns only the copy into increases (`initial_value: drop`, `max_staleness: 2h`). What that means for the numbers:

- A failing Job is sampled at every interval, between its retries too: the receiver reports every Job until it is deleted.
- A Job's first sample after the agent starts, and a new Job's first sample, send no increase: the agent cannot tell a new Job's first failures from an old Job's history. So a Job whose only pod fails within its first half-minute (the collection interval) is not counted. A Job recreated under the same name (a Helm hook's, a migration Job a deploy replaces) has a new UID and starts a new count at 0 rather than reading as failures.
- A sample whose count went down in the same Job (before Job tracking with finalizers, GA in Kubernetes 1.26, the count is of the failed pods that still exist) sends no increase, and the next failure is counted from it.
- The copy shares the count's resource, so it carries what `k8s.job.failed_pods` carries: the Job's name, UID and namespace, and the cluster's attributes. The Job is the workload: a monitor scoped to a Job, or grouped by one, gets its failures. The pods a Job retries with leave its resource as it is, so its failures stay one series. The receiver does not put the CronJob that created a Job on the Job's metrics, and `k8sattributes` adds nothing to them (a Job's resource names no pod to look up), so neither metric carries `k8s.cronjob.name`: a CronJob's runs are Jobs named after it.
- `filters.metrics` applies to it under its own name: an allowlist in `filters.metrics.include` must list `k8s.job.failed_pods.increase`, or the template gets no data.

The copy's gauge is made a sum in the same context as the restarts' (see [Container restarts](#container-restarts)).

## Upgrading

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values
```

`--reset-then-reuse-values` (Helm 3.14+) keeps the values you set — what `helm get values` lists — and takes every other value from the new chart's `values.yaml`, so what the new chart added or changed there applies. On Helm 3.13 and earlier, upgrade with the values you set instead:

```bash
helm repo update
helm get values kubernetes-agent -n oneuptime-agent -o yaml > values.yaml && \
  helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent -f values.yaml
```

Add any `--set` you need to either command: it overrides what the release had.

> ⚠️ **Don't upgrade with `--reuse-values`.** It renders the new chart with the previous release's values, and those include the defaults of the chart you upgrade *from*: Helm puts them in place of the new chart's `values.yaml` ([`reuseValues`](https://github.com/helm/helm/blob/v3.14.0/pkg/action/upgrade.go)). So nothing the new chart changed or added there applies, on this upgrade or any later `--reuse-values` one. A release installed from 14.0.10 and upgraded that way keeps OBI `v0.9.0` instead of this chart's `v0.14.0`, misses the newer eBPF exclusions (`*/chrome_crashpad_handler`), and leaves every newer setting unset.
>
> The chart says when this has happened. Its `values.yaml` carries the version of the chart it comes with (`chartDefaultsVersion`, stamped at release), and when that is not the chart's own version, the notes Helm prints after the install or upgrade end with a **WARNING** that names what is stale (the OBI image tag, when it is not this chart's) and the command that fixes it for that release. To check yourself, compare `helm get values <release> -n <namespace> --all | grep chartDefaultsVersion` (nothing, on a chart from before it) with the chart version `helm list -n <namespace>` shows.
>
> What it cannot see: a template gets the merged values, never which of them you set. A release on this chart's defaults never warns, so a value you pin on purpose is never reported; a release on an older chart's defaults has its OBI tag named even when you pinned it, and the fix keeps a pinned value as it is. A values file that copies a whole older `values.yaml` (or `helm get values --all`) pins that chart's defaults, `chartDefaultsVersion` among them, and warns on every upgrade: keep only the values you changed in it, and upgrade with `-f` and that file but without `--reuse-values` or `--reset-then-reuse-values`, which would keep the copy the release stored.

> **The Kubernetes AI agent, eBPF auto-instrumentation and cost monitoring now run only when you turn them on.** Earlier charts ran all three by default: `aiAgent.enabled` and `ebpf.enabled` were `true`, and `cost.enabled` was `auto`. An upgrade that takes this chart's defaults (`--reset-then-reuse-values`, or `-f` with the values you set) turns off each one your release left at its old default. A cluster that relied on the old default for the AI agent must set `aiAgent.enabled: true`, or OneUptime AI loses its `kubectl` on the cluster; do the same with `ebpf.enabled: true` for eBPF traces and `cost.enabled: auto` for cost monitoring. Add them to the upgrade (`--set aiAgent.enabled=true`), or set `profile=full`, which turns all three on. Left off, there is no AI agent pod, no privileged eBPF DaemonSet and no cost pods.

> **cAdvisor's throttling and OOM counters and each node's OS metrics are now off by default.** No OneUptime page or monitor template reads them: `container_cpu_cfs_throttled_seconds_total`, `container_cpu_cfs_periods_total`, `container_oom_events_total`, and the `system.*` metrics the node collector sent with `k8s.node.name`. Yet they cost every node on every scrape. The kubelet renders its whole cAdvisor exposition for the collector to keep three metrics. The OS metrics are about 380 data points a scrape on a 32-vCPU node, read through the node's root filesystem, `/proc` and `/sys`, which the node collector no longer mounts. An upgrade that takes this chart's defaults (`--reset-then-reuse-values`, or `-f` with the values you set) stops both, and its notes say so. A chart or monitor of your own on them then gets no new data, without an error. To keep them, add `--set cadvisor.enabled=true --set hostMetrics.enabled=true`: they come back as before, `system.cpu.time` per CPU included. A `--reuse-values` upgrade keeps them, and its notes name them among what is stale.

> **With the bundled cost engine, the Kubernetes Cost dashboard's prices follow the engine the cost agent reads.** When the agent reads the cluster's own Kubecost or OpenCost instead of the bundled OpenCost (`cost.engine.preferExisting`), the collector now scrapes that engine's price metrics, so the dashboard shows the prices the cluster's Costs pages show. The collector's `cost-engine` job asks the agent where to scrape (Prometheus `http_sd`, through the agent's Service on port 13134), as it already did with `cost.engine.url` set; it logs `Unable to refresh target groups` once if it starts before the agent. Nothing to do, unless you pinned `cost.agent.image.tag` to a release older than this chart: that agent answers no `/scrape-targets`, so the dashboard would get no prices. Leave the tag empty, or pin this chart's version. Memory right-sizing now reads the Prometheus the cluster's own engine reads, found by the agent, so with `cost.engine.url` set it needs `cost.engine.prometheusUrl` only for Kubecost 3, which reads none.

> **A Kubecost that reads your cloud bill now brings its reconciled prices into OneUptime.** It reconciles each hour with the bill about two days later, after the cost agent sent the hour at list prices, so the cost agent reads each hour such a Kubecost priced again, 36 hours, 47 hours and 4 days after it, and sends what changed; the Costs pages say how far the figures are reconciled. Nothing to do, but a OneUptime older than this chart skips these later readings, so upgrade OneUptime too. Kubecost keeps hourly figures for 49 hours by default, so an hour it reconciles after that keeps the figure last read; to bring every reconciliation in, keep its hourly figures 4 days (`kubecostAggregator.etlHourlyStoreDurationHours: 96` on Kubecost 2, `aggregator.retention1h: 96` on Kubecost 3).

> **The agent grants `nodes/proxy` only where a node needs it.** Charts before this one granted it on every cluster, so every cluster running the agent failed CIS Kubernetes Benchmark 5.1.10 on the cluster's Compliance page. Nothing to do: on Kubernetes 1.36 and later the upgrade drops it, and `kubeletstats` reads each node's pod list with `nodes/pods` instead; the bundled cost Prometheus now reads cAdvisor from each node's kubelet (`nodes/metrics`), except on the `eks-fargate` preset. On an older cluster the role keeps `nodes/proxy` for kubelets older than 1.33, which allow the pod list only with it; once every node runs 1.33 or later, upgrade with `--set kubeletstats.nodesProxy=false` to drop it, or, on the Amazon EKS add-on, add `{"kubeletstats": {"nodesProxy": false}}` to its configuration values. The cluster's Compliance page says which of these applies. See [`kubeletstats.nodesProxy` and `cost.prometheus.nodesProxy`](#common).

> **The collectors' components carry the names collector 0.167.0 gives them.** `kubelet_stats`, `k8s_attributes`, `k8s_objects`, `host_metrics`, `file_log`, `resource_detection` and `cumulative_to_delta`, and the `otlp_http` exporter, replace the aliases collector 0.167.0 still takes but warns about at startup (`kubeletstats`, `k8sattributes`, `k8sobjects`, `hostmetrics`, `filelog`, `resourcedetection`, `cumulativetodelta`, `otlphttp`), which a later collector will drop. Nothing to do: each is renamed only on a collector that knows its new name, so a release that keeps an older collector image (an upgrade with `--reuse-values`, or a pinned `image.tag`) keeps the old names. No state is kept under a component's name: the node collector reads pod logs from the end of each file when it starts (`start_at: end`), so, as on any upgrade, lines written while its pods restart are not read, and nothing else is lost.

> ⚠️ **Job Failures reads `k8s.job.failed_pods.increase`, which an agent from an older chart does not send.** Upgrade the agent first: a monitor made from the template against an older agent never fires. A monitor made from the template before the upgrade keeps reading how much `k8s.job.failed_pods` grew within each minute, which misses about half of a Job's failures: delete it and create it again from the template. See [Job failures](#job-failures).

> ⚠️ **CrashLoopBackOff Detection reads `k8s.container.restarts.increase`, which an agent from an older chart does not send.** Upgrade the agent first: a monitor made from the template against an older agent never fires. A monitor made from the template before the upgrade keeps reading how much `k8s.container.restarts` grew within each minute, which misses about half of a crash loop's restarts: delete it and create it again from the template. Agents from the first charts that send the increase send it without the workload names, so a monitor scoped to a workload gets none of its restarts from them until they are upgraded. See [Container restarts](#container-restarts).

> ⚠️ **Self-hosted OneUptime: upgrade the server first, or install the chart version that matches it.** The eBPF tracer this chart runs (OBI v0.14) names a called service in `service.peer.name` and reports a message broker's own Kafka/MQTT/NATS spans as producer/consumer spans; OneUptime servers older than this chart read neither, so the service map loses named peers and Queues count each broker as a producer and consumer of its topics. It also records its own Node.js agent injection as short `GET /json/list` and `GET /*` traces on every Node.js app, which only current servers drop.

> ⚠️ **eBPF span metrics are renamed.** `ebpf.features.spanMetrics` now asks OBI for `application_span_otel` instead of `application_span`, which OBI deprecated (it logs `metrics feature is deprecated ... feature=application_span use=application_span_otel` on every start) and will remove. The series are the same — same spans, same attributes (`service.name`, `span.name`, `span.kind`, `status.code`, …), same buckets — under new names. A OneUptime dashboard, chart or metric monitor built on an old name gets no new data after the upgrade, without an error, so move it to the new name, and update any `filters.metrics.include` or `exclude` entry that names one:
>
> | Before | After |
> | --- | --- |
> | `traces_spanmetrics_calls_total` (counter) | `traces.span.metrics.calls` (counter) |
> | `traces_spanmetrics_latency` (histogram, seconds, no unit set) | `traces.span.metrics.duration` (histogram, unit `s`) |
>
> Data sent before the upgrade keeps its old name. This applies with `--reuse-values` too, whatever `ebpf.image.tag` the release keeps: every OBI release accepts `application_span_otel` (OBI before v0.11 names the series `traces_span_metrics_duration` and `traces_span_metrics_calls_total`). Within OneUptime, only Metrics AI reads these metrics: it counts them, under any of these names, as a service's request metrics, so the upgrade does not make it report **Missing Request Metrics**. OneUptime's pages and the service map do not read them.
>
> Earlier versions of this README said the feature also sent request and response sizes. It never did: those come from a separate OBI feature, `application_span_sizes`, which is deprecated too and which this chart has never turned on.

### Upgrading to the Kubernetes AI agent

This chart runs the [Kubernetes AI agent](#kubernetes-ai-agent-ai-investigations-and-fixes) — one new, read-only pod — when `aiAgent.enabled` is true, as every install command in this README sets it, or with `profile=full`. An upgrade with `--reuse-values` from an older chart turns it on too: those charts either had no `aiAgent.enabled`, which this chart reads as on, or had it on by default. Before you upgrade:

- **Self-hosted OneUptime: upgrade the OneUptime server first.** The agent needs a server of this chart's version or newer. Against an older server it only logs that the server has no Kubernetes AI agent API and keeps retrying; the AI agent itself does not affect telemetry (but see [Upgrading](#upgrading) for the eBPF tracer).
- **The new pod pulls `docker.io/oneuptime/agent` (at this chart's release tag).** If the cluster cannot pull from Docker Hub, or you upgrade with `--wait` / `--atomic`, Terraform or Flux behind an image allowlist, mirror the image (`--set aiAgent.image.repository=<your-registry>/oneuptime/agent`, plus `aiAgent.imagePullSecrets` if the mirror needs a login) or pass `--set aiAgent.enabled=false`. Otherwise the upgrade can wait on a pod that never starts.
- **To go back to an older chart, use `helm rollback <release> <revision>`**, not `helm upgrade --version <older> --reuse-values`: the stored values now include `aiAgent`, which an older chart's schema rejects.
- **This is not the "AI Agent" retired in OneUptime 12.** That was part of the OneUptime server chart (it became the Runner); this is a new pod in the Kubernetes agent chart.

If you used `aiAccess` (charts 14.0.2 to 14.0.8), the in-cluster Runner it deployed (`<release>-ai-runner`) is replaced by the agent (`<release>-ai-agent`) on this upgrade, and your settings carry over by one rule — **an `aiAgent` key you set wins; otherwise the stored `aiAccess` value; otherwise the default**:

| Setting | Comes from |
| --- | --- |
| On / off | `aiAgent.enabled` (off by default; on when the release stores none, as a 14.0.x release upgraded with `--reuse-values` does). A stored `aiAccess.enabled=false` does not turn the agent off — it was every 14.0.x release's default, chosen or not — so use `--set aiAgent.enabled=false`. |
| Write access | `aiAgent.fixes` (any level but `off`), else `aiAgent.remediation.enabled`, else `aiAccess.enabled` **and** `aiAccess.remediation.enabled`, else off. `--set aiAgent.fixes=off` revokes write access carried over from `aiAccess`. |
| What AI may do | `aiAgent.investigation` and `aiAgent.fixes`. A release upgraded with `--reuse-values` from an older chart sets neither, so a cluster whose settings were chosen on its AI → Agent page keeps them; set either one to move them to the chart. |
| Write namespaces | `aiAgent.remediation.namespaces` (an empty list means cluster-wide), else `aiAccess.remediation.namespaces` when write access was on. |
| Node operations | `aiAgent.remediation.nodeOperations`, else `aiAccess.remediation.nodeOperations`, else on. |
| Extra environment | `aiAgent.extraEnv` (`--set-json 'aiAgent.extraEnv=[]'` clears it), else `aiAccess.extraEnv`, so proxy settings keep working. |
| Image and resources | `aiAgent.image` and `aiAgent.resources` only. `aiAccess.image` (the Runner image) and `aiAccess.resources` are ignored. |

> **An upgrade fails with `namespaces "<name>" not found`?** `aiAgent.remediation.namespaces` (or a carried-over `aiAccess.remediation.namespaces`) lists a namespace that does not exist (or no longer does): the chart puts a RoleBinding in each listed namespace and never creates one. Create the namespace, or upgrade with the list minus that namespace — `--set "aiAgent.remediation.namespaces={web}"`, or `--set-json 'aiAgent.remediation.namespaces=[]'` to go back to the cluster-wide binding. `--set aiAgent.remediation.namespaces=null` does not reset a stored list under `--reuse-values`, so that upgrade fails with the same error. Take a namespace off the list before you delete it.

## Uninstalling

```bash
helm uninstall kubernetes-agent --namespace oneuptime-agent
kubectl delete namespace oneuptime-agent
```

## Troubleshooting

See the [Install the Kubernetes Agent](https://oneuptime.com/docs/monitor/kubernetes-agent) guide — it covers the "hostPath blocked" error, missing logs, and horizontal sharding for large clusters.

### The cluster shows "Disconnected" and/or no data appears — run the diagnostic script

This is usually one problem, not two: telemetry isn't being accepted, so the cluster never connects and nothing ingests. The most common cause — especially after a reinstall — is a **wrong or revoked ingestion key**. The OTLP endpoints refuse it with `401` (`422` for a disabled key or a browser key), and since neither is retried the collector drops every batch, logging one `Exporting failed. Dropping data.` error per batch. The pods stay Running and Ready, so that line is easy to miss.

The bundled script checks pod health, decodes/validates the key, tests cluster egress, and asks OneUptime whether the token is actually accepted — then prints a single root-cause verdict:

```bash
curl -fsSL https://oneuptime.com/install/kubernetes-agent/troubleshoot.sh \
  | bash -s -- -n oneuptime-agent
```

Every OneUptime serves the script for its own release at `<your OneUptime URL>/install/kubernetes-agent/troubleshoot.sh`: on a self-hosted OneUptime, use its URL in place of `https://oneuptime.com`. Open that address in a browser to read the script before you run it.

It only reads cluster state and runs a couple of probes — it changes nothing. For the most accurate egress test, install with `--set debug.enabled=true` first (see below), then re-run.

To validate a key by hand (`200` = valid, `401` = unknown/revoked):

```bash
curl -i -H "x-oneuptime-token: <YOUR_INGESTION_KEY>" "$ONEUPTIME_URL/otlp/v1/validate"
```

### Mixed-OS clusters (Windows node pools)

All agent images are Linux-only, so every workload in the chart pins itself to Linux nodes with a `kubernetes.io/os: linux` nodeSelector. On clusters with Windows node pools (e.g. AKS), the DaemonSets skip Windows nodes instead of sitting in `ImagePullBackOff` there. If you're upgrading from a chart version without the pin and see agent pods stuck in `ImagePullBackOff` on Windows nodes, `helm upgrade` to the current version; the stuck pods are removed automatically once the pin applies.

Cluster-level telemetry about Windows nodes and their pods (node conditions, pod phases, Kubernetes events, kube-state-metrics) still flows — it comes from the Kubernetes API, not from an agent on the node. What Windows nodes don't get is node-local collection: host OS metrics, kubelet/cAdvisor scrapes, eBPF traces, profiling — and, in the default `daemonset` log mode, pod logs.

**To collect logs from pods on Windows nodes**, enable hybrid mode:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set logs.windowsPods.enabled=true
```

This runs the API log tailer alongside the DaemonSet, restricted to pods on Windows nodes — Linux pods keep the cheaper node-local file tailing, and the two collectors partition pods by node OS so no line ships twice.

Two things to know when enabling hybrid mode:

- **Tailer image version**: the Windows-only restriction lives in the tailer image (`NODE_OS_INCLUDE`), which ships with the same OneUptime release as this chart. An **older tailer image ignores it and tails every pod** — silently shipping every Linux pod's logs twice. If you pin `logs.api.image.tag`, use a version no older than this chart's release; if a node may have cached a stale `release` tag (the default `pullPolicy` is `IfNotPresent`), add `--set logs.api.image.pullPolicy=Always` for the upgrade.
- **Severity filtering**: with `filters.logs.minSeverity` set, stdout lines with no recognizable level are dropped as INFO on the DaemonSet path (it sees the stdout/stderr marker on disk; a stderr line with no recognizable level has no severity, and is kept) but kept on the API path (the log API strips the marker, so the tailer errs toward keeping). Windows pods can therefore ship more unlabelled stdout lines than Linux pods under a severity filter.

### Application pods crash with SIGSEGV after enabling log ↔ trace correlation

If you enabled `ebpf.logToTraceCorrelation` (off by default) and **.NET application pods start crashing with `Exit Code: 139`** (SIGSEGV) within seconds of the eBPF DaemonSet starting, the cause is almost always a conflict with an `LD_PRELOAD`-based APM agent in the same pods.

Affected APM agents:

- **Dynatrace OneAgent** (`liboneagentproc.so`)
- **New Relic** (`libnewrelic*.so`)
- **AppDynamics** (`libappdynamics*.so`)
- **Datadog** (`libdd*.so`)
- **Instana** (`libinstana*.so`)

These agents wrap libc `write()` and hold pointers into the caller's stdout buffer. OBI's log enricher zeroes the original buffer with NULs before re-emitting the enriched line — that buffer rewrite races with the APM agent's write wrapper and crashes the host process. On Dynatrace specifically, the OneAgent's watchdog `write()` to its PID file also stalls past the 10s liveness threshold, sending Dynatrace itself into a restart loop on every node.

**Immediate mitigation** — disable the log enricher (keeps the rest of eBPF working):

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.logToTraceCorrelation=false
```

Then `kubectl rollout restart` the affected deployments (stagger one at a time — a simultaneous cluster-wide restart concentrates the failure).

**If you need log ↔ trace correlation alongside an APM agent**, scope `ebpf.logEnricher.services` so the enricher skips the pods running the APM. OBI's `log_enricher` only accepts positive selectors (no `exclude_services`) — list only the workloads you want enriched. Two common recipes:

```yaml
# Enrich only pods you've explicitly opted in (label them apm-agent=none).
ebpf:
  logToTraceCorrelation: true
  logEnricher:
    services:
      - service:
          - k8s_pod_labels:
              apm-agent: "none"
```

```yaml
# Enrich only runtimes where LD_PRELOAD-based APMs typically aren't injected.
# Dynatrace's .NET agent uses LD_PRELOAD; the Python/Go/Node/Ruby paths don't.
ebpf:
  logToTraceCorrelation: true
  logEnricher:
    services:
      - service:
          - languages: "python,go,nodejs,ruby"
```

### The containers' logs hold lines of zero bytes

With `ebpf.logToTraceCorrelation` on (it is off by default), each line that a matched process writes stands twice in its container's log file on the node: once as zero bytes of the same length, and once with the trace ids. OBI's log enricher cannot stop a write. It overwrites what the process wrote with zero bytes, up to 8 KiB of it, and then writes the line again itself. It does so for every line, JSON or not, with a trace to link or without, and whether `ebpf.logEnricher.plainText` is on or off. No OBI release up to 1.0.1 has an option against it.

The node collector drops the zero bytes, so OneUptime shows each line once. On the node:

- The container's log file fills, and rotates, about twice as fast.
- `grep` takes the file, or what `kubectl logs` prints, for a binary one. Give it `-a`.
- Another log collector on the node has to drop these lines too: `^[\x00\s]*$` matches them. In Fluent Bit that is a `grep` filter with `Exclude log ^[\x00\s]*$`.

Match only the services whose logs you link, as each other service pays the same price for nothing:

```yaml
ebpf:
  logToTraceCorrelation: true
  logEnricher:
    services:
      - service:
          - k8s_pod_labels:
              app: "checkout"
```

Services that send their logs over OpenTelemetry have the trace ids on them already, and so have OneUptime's own pods where `openTelemetryExporter` is set in OneUptime's chart: leave those out.

### Application pods fail or restart after enabling the agent (service mesh)

If you run a service mesh (Linkerd, Istio, Consul Connect) or an eBPF-based CNI (Cilium, Calico-eBPF) and application pods start failing, timing out, or restarting after the agent installs, there are two interactions to be aware of:

1. **OBI's trace propagation rewrites in-flight traffic.** Service-mesh proxies and eBPF CNIs validate the bytes they receive, and *every* propagation mode alters them — `tcp` and `all` append a TCP option via Traffic Control, and even `headers` widens the request buffer in place for plaintext HTTP (and falls back to the TCP-option path for HTTPS, which OBI cannot read). That can fail mTLS, get dropped by the CNI, or confuse the proxy. The chart ships `ebpf.contextPropagation: true`, so in such a cluster turn it off. Confirm the release's value with `helm get values <release> -n oneuptime-agent -a | grep -A2 contextPropagation`, then:

    ```bash
    helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
      --namespace oneuptime-agent --reset-then-reuse-values \
      --set ebpf.contextPropagation=false
    ```

2. **OBI attaches uprobes to executables — including sidecars.** Attaching to `linkerd2-proxy`, `envoy`, or a CNI agent can stall the binary. The default `ebpf.excludeExePaths` already lists the common ones (`linkerd2-proxy`, `envoy`, `istio-pilot-agent`, `pilot-agent`, `cilium-*`, `calico-node`, `kube-router`). If you maintain your own exclude list, make sure these basenames are present.

**Do NOT add broad globs like `*/proxy` to `excludeExePaths`** — `*/proxy` will also match *your* binaries (`auth-proxy`, `oauth2-proxy`, ...) and silently drop their traces. List the specific sidecar basename instead.

### Large HTTP responses hang mid-transfer after installing the agent

Symptoms: small requests are fine, but responses over roughly 64KB through an L7 proxy (nginx, an ingress controller) stall part-way through the body and never complete — the client sits on a half-received payload until it times out. Downloads, large JSON API responses, and image/artifact pulls are the usual casualties. Nothing in the application or the proxy logs an error, because from their side the write succeeded; the bytes just stop arriving.

This is `ebpf.contextPropagation`. To fit the `traceparent` in, OBI rewrites the outbound stream in the kernel — widening the request buffer in place for plaintext HTTP, or appending a TCP option from a Traffic Control hook for TLS and raw TCP. Both require the connection's byte accounting to be fixed up afterwards, and when that fixup is wrong the stream desynchronizes. The break only shows up once a transfer is large enough for the rewrite to span segments, which is why small requests look healthy and it reads as an application bug.

Confirm by turning propagation off and retrying the transfer:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set ebpf.contextPropagation=false
kubectl rollout restart daemonset -n oneuptime-agent -l component=ebpf-instrument
```

Existing stuck connections do not recover on their own — they were already desynchronized — so restart the clients holding them. `true` is the shipped default, and a release keeps whatever value it carried through `--reuse-values` upgrades — so verify with `helm get values -a` rather than assuming from your chart version.

If you need cross-service trace linking back, prefer instrumenting the services with an OpenTelemetry SDK (which propagates `traceparent` in userspace, with no kernel rewriting) over re-enabling this. If you do re-enable it, do so on a non-production cluster first and verify large transfers through your proxy before rolling it further.

### ClickHouse crash-loops with `CORRUPTED_DATA` after enabling the agent

If a ClickHouse pod refuses to start and its logs show:

```
<Error> Application: Code: 246. DB::Exception: Calculated checksum of the executable
(...) does not correspond to the reference checksum stored in the executable (...).
(CORRUPTED_DATA)
```

the binary is fine — this is OBI attaching a **uprobe** to `/usr/bin/clickhouse` and patching its in-memory text. ClickHouse hashes its own executable at startup and aborts when the hash changes. Because OneUptime's own telemetry store is ClickHouse, an un-excluded agent will crash-loop the platform's database.

The default `ebpf.excludeExePaths` ships `*/clickhouse`. **Older releases of this chart listed it too, but passed the list to OBI as `OTEL_EBPF_EXCLUDE_AUTO_TARGET_EXE`, which is not an OBI setting — no exclusion was ever applied.** The list now reaches OBI through its config file (`discovery.exclude_instrument`), so upgrade the agent first. If you maintain a custom exclude list, make sure `*/clickhouse` is on it and roll the agent:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set 'ebpf.excludeExePaths=...existing list...\,*/clickhouse'
```

(`--set` splits on commas, so each comma inside the list is escaped as `\,`; a values file needs no escaping.) Then restart the affected ClickHouse pod(s) — `kubectl delete pod -l app.kubernetes.io/name=clickhouse -n <ns>` — so it boots without the uprobe attached. Instrumenting a database server via uprobes has little value anyway; observe it through native metrics and client-side traces instead.

### No traces appear even though OBI pods are running

Three things to check, in order:

1. **`ebpf.autoTargetExe`** — defaults to `*` (everything OBI can recognize). If you've narrowed it, your services may not match.
2. **`ebpf.excludeExePaths`** — make sure your service's binary basename isn't in here, and that you haven't added a broad glob like `*/proxy` or `*/app` that matches it accidentally. Run `helm get values <release>` to see the effective list.
3. **Service mesh** — if all your traffic flows through `linkerd2-proxy` or `envoy` and those are excluded (correctly — see above), OBI still sees the application's local connection to the sidecar on `127.0.0.1`. If you see no traces at all, also check that `ebpf.printTraces=true` shows spans in the OBI pod's stdout:

    ```bash
    helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
      --namespace oneuptime-agent --reset-then-reuse-values \
      --set ebpf.printTraces=true
    kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=200
    ```

    No spans there means OBI isn't capturing traffic on that node. Spans there but nothing in OneUptime means the OTLP export path is broken — check the metrics-collector Deployment logs.
4. **The service exports OTLP itself** — with `ebpf.excludeOtelInstrumentedServices: true` (OBI's default), OBI stops exporting eBPF traces for a process as soon as it sees it send OTLP. If that app's SDK reports to a different project or backend, set it to `false`.

### Every trace is a single span

Check what kind of span it is before anything else:

- **`GET /json/list` or `GET /*` on port 9229, from 127.0.0.1, on a Node.js app** — OBI's own Node.js agent injection, not your app's traffic; see [What eBPF traces look like](#what-ebpf-traces-look-like). OneUptime drops these on ingest, so seeing them means the OneUptime server predates that: upgrade a self-hosted server to this chart's version or newer.
- **A bare database command (`set`, `evalsha`, `SELECT`)** — a database server's own span or a call made outside any request. These cannot be linked; `ebpf.dropDatabaseServerSpans` and `ebpf.dropUnlinkedDatabaseCalls` (both on by default) drop them. Only an explicit `false` turns either off — a key missing from `helm get values` (a release upgraded with `--reuse-values`) counts as on. To see what is actually running: `kubectl get configmap -n oneuptime-agent kubernetes-agent-deployment -o yaml | grep -A4 'filter/ebpf-unlinked-db:'`.
- **A bare HTTP or gRPC call (`POST /`, `PUT /apis/*/...`) from a worker or a controller** — a call made outside any request. `ebpf.dropUnlinkedClientCalls=true` drops them, at a cost: read [What eBPF traces look like](#what-ebpf-traces-look-like) first. It is off unless set to `true`, after an upgrade with `--reuse-values` too. To see whether it runs: `kubectl get configmap -n oneuptime-agent kubernetes-agent-deployment -o yaml | grep -A4 'filter/ebpf-unlinked-client:'`.
- **A request (`GET /api/...`) with none of its downstream calls under it, from a Node.js service** — OBI's Node.js agent is not running in that process. Check that OBI identified the process as Node.js (`type=nodejs` on its `instrumenting process` line), then what OBI's Node.js injector (`component=nodejs.Injector`) logged:

    ```bash
    kubectl logs -n oneuptime-agent -l component=ebpf-instrument --tail=-1 \
      | grep -E 'instrumenting process.*cmd=[^ ]*node|component=nodejs\.Injector|skipping agent injection'
    ```

    - `type=rust` on a `node` executable means that OBI cannot identify the Node.js build: Node.js 26 and later contain Rust code, and OBI before v0.14 checked for Rust before checking for Node.js. OBI v0.14, the chart's default, fixes this. An older tag stays in place if you pinned one, or if you upgraded with `--reuse-values`, which keeps the previous chart's default (`v0.9.0` before chart 14.0.12, `v0.13.0` in 14.0.12) even though `helm get values` does not list it; the chart's notes warn about the latter. Check with `kubectl get daemonset -n oneuptime-agent -l component=ebpf-instrument -o jsonpath='{.items[*].spec.template.spec.containers[0].image}'`, and move it to `v0.14.0` or later (`--set ebpf.image.tag=v0.14.0`, or upgrade with `--reset-then-reuse-values` on Helm 3.14+).
    - `Script successfully injected` means the agent is in. OBI v0.13 logs a `loading NodeJS instrumentation pid=…` line before each attempt; v0.14 logs it at debug only (`--set ebpf.logLevel=debug`).
    - On OBI v0.13, `Node.js process has a custom SIGUSR1 handler, skipping agent injection` means the app uses SIGUSR1 itself, and OBI will not interfere.
    - On OBI v0.14, `skipping Node.js agent injection` comes with a `reason=`: `process has a custom SIGUSR1 handler` or `process source files reference SIGUSR1` (the app uses the signal itself, and OBI will not interfere), `SIGUSR1 is neither caught nor ignored, so it would terminate the process` or `SIGUSR1 handling is unknown`, `the Node.js version could not be read from the executable`, or `Node.js … does not provide AsyncLocalStorage` (older than 12.17, or a 13.x before 13.10).
    - `couldn't attach NodeJS injector` (an error) means the injection was tried and failed; its `error=` says why.
    - `injection queue is full, skipping agent injection runtime=node` means OBI found more than 100 Node.js processes at once (at OBI start on a busy node, for example). Restart the affected app pod to have it injected; restarting OBI rediscovers everything at once and can overflow again.
    - No injector line at all for a `type=nodejs` process: check that `ebpf.nodejs.enabled` is not `false`, which turns the agent off entirely.
- **A request whose caller is in another service** — expected when the two run on different nodes: cross-node links need trace context on the wire. See *Cross-service trace linking* above.

### `kubectl exec` into an agent pod fails — no shell, curl, or bash

```
$ kubectl exec -it <agent-pod> -- bash
error: exec: "bash": executable file not found in $PATH
```

This is expected, not a bug. The metrics-collector Deployment and the
log-collector DaemonSet run the upstream OpenTelemetry Collector image, which is
**distroless** (built `FROM scratch`): it contains only the collector binary and
CA certs — no `/bin/sh`, no `bash`, no `curl`. There's nothing to exec into.

You usually hit this when verifying connectivity from inside the cluster to your
OneUptime instance (DNS, NetworkPolicy, egress proxy, TLS). Two ways to get a
shell that shares the agent pod's network:

**Option A — ephemeral debug container (recommended, no install change).**
Requires Kubernetes ≥ 1.23. Leaves no permanent footprint:

```bash
# Pick a pod (metrics collector shown; use component=log-collector for logs)
POD=$(kubectl get pod -n oneuptime-agent \
  -l component=metrics-collector -o name | head -1)

kubectl debug -it "$POD" -n oneuptime-agent \
  --image=nicolaka/netshoot --target=otel-collector -- bash
# then, from the shell:
curl -v https://oneuptime.example.com/otlp/v1/metrics
```

The ephemeral container shares the pod's network namespace, so this tests the
**exact** egress path the collector uses. `--target=otel-collector` also shares
the PID namespace so you can inspect the collector process and its filesystem
via `/proc/<pid>/root`.

**Option B — built-in debug sidecar (`debug.enabled`).** If you need a shell
resident in every agent pod (e.g. recurring debugging, or a cluster that blocks
ephemeral containers), enable the debug sidecar. It injects a `debug` container
(default `nicolaka/netshoot`) into the metrics Deployment and the logs DaemonSet
and turns on `shareProcessNamespace`:

```bash
helm upgrade kubernetes-agent oneuptime/kubernetes-agent \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set debug.enabled=true

kubectl exec -it "$POD" -n oneuptime-agent -c debug -- bash
# $ONEUPTIME_URL is preset in the sidecar:
curl -v "$ONEUPTIME_URL/otlp/v1/metrics"
```

This adds an always-running container to every agent pod (extra resources +
attack surface), so **turn it back off** once you're done:
`--set debug.enabled=false`. `curl`, `dig`, and `nslookup` work out of the box;
`ping`/`traceroute`/`tcpdump` need raw sockets — grant them with
`--set 'debug.securityContext.capabilities.add[0]=NET_RAW'`. See the `debug.*`
keys in [`values.yaml`](values.yaml) for all options.

**The log tailer (`logs.mode: api`).** Its image is OneUptime's own agent and has
no shell either, and the debug sidecar is not added to its pod. Use an ephemeral
debug container there:

```bash
POD=$(kubectl get pod -n oneuptime-agent \
  -l component=log-collector -o name | head -1)

kubectl debug -it "$POD" -n oneuptime-agent \
  --image=nicolaka/netshoot --target=log-tailer -- bash
# then, from the shell:
curl -v https://oneuptime.example.com/otlp/v1/logs
```

Any HTTP status in the answer, also `405`, shows that the pod reaches OneUptime.
What OneUptime says to the logs themselves is in the tailer's own log
(`kubectl logs "$POD" -n oneuptime-agent`).

## Source

- Chart: [`HelmChart/Public/kubernetes-agent/`](https://github.com/OneUptime/oneuptime/tree/main/HelmChart/Public/kubernetes-agent)
- Agent image (log tailer, cost agent and AI agent): [`rust/crates/ou-agent/`](https://github.com/OneUptime/oneuptime/tree/main/rust/crates/ou-agent)
