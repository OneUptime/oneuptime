# OneUptime Runner

One self-hosted agent that does the work OneUptime cannot do from the outside.

A Runner runs **inside your infrastructure**, holds **your** credentials, and
talks to OneUptime over a single outbound HTTPS connection. It accepts no
inbound connections and never exposes a port to OneUptime.

It serves three kinds of work:

| Work | Default | What it does |
| --- | --- | --- |
| Runs Runbooks | on | Claims Bash and JavaScript runbook steps and executes them here, so the systems being operated on never need to be reachable from OneUptime. |
| AI code fixes | when a code repository picks it | Claims the AI code-fix runs of the code repositories that pick this Runner in their settings in Code, works in them and opens pull requests **ready for review**. Never writes to the default or protected branches, and never merges. |
| Runs AI Remediation Commands | off | AI auto-remediation may execute policy-checked Bash commands on this host. Suggest-mode commands run only after one-click human approval; FullAuto runs only commands matching the rule's operator allowlist. A built-in denylist refuses destructive commands regardless. |

The two capabilities are set **in the dashboard**, on the Runner itself; AI
code fixes follow the code repositories that pick the Runner, in Code. The
Runner adopts a change on its next heartbeat — within a minute by default — so
either takes effect without restarting or redeploying the container.

## The Kubernetes agent mode is deprecated

Earlier versions of the Kubernetes agent chart installed a Runner of their own
(`kubernetes-agent/<cluster>`, turned on with `aiAccess.enabled=true`) so
OneUptime AI could run kubectl in the cluster. That mode is **deprecated**. The
chart now runs the **Kubernetes AI agent** (`oneuptime/kubernetes-ai-agent`)
instead: a separate, smaller image that is not a Runner and never appears on
the Runners page. Upgrading the chart replaces the in-cluster Runner with it
and carries its settings over.

Until its chart is upgraded, a legacy in-cluster Runner keeps working, with
the limits it always had (see [AI kubectl access](#ai-kubectl-access)). It
only runs kubectl for its own cluster, so its row cannot be renamed, **Runs
Runbooks** cannot be turned on for it and no code repository can pick it (its
page in the dashboard leaves the name and that switch out), and it is never
accepted as an AI rule's command Runner. While the cluster's
Kubernetes AI agent is online, the server refuses the legacy Runner's
registration; the Runner keeps retrying, so a `helm rollback` of the chart
within a week of the upgrade brings it back once the AI agent has stopped.
After a week offline, OneUptime removes the old Runner's row if nothing else
uses it (no secret runbook variables, runbooks, code fixes or remediation
rules). A Runner rolled back after that registers again but is not bound to
its cluster: bind it with the API or Terraform (the cluster's **AI Access
Runner**), or upgrade the chart again.

## Install

Create a Runner in the dashboard (**Runbooks → Runners → Create**), copy the id
and key it shows you once, then run:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -d oneuptime/runner:release
```

`release` is the newest release, the one oneuptime.com runs. Against a
self-hosted OneUptime, start the release it runs, `oneuptime/runner:<version>`,
as the command on the Runner's page in the dashboard does: the newest release
can be ahead of a server that has not upgraded yet.

To have AI work in a code repository on this Runner as well, pick the Runner
in that repository's settings in Code: **Edit Settings**, then its **Runner**
step. It starts claiming that repository's work on its next heartbeat.

## Configuration

| Variable | Default | Notes |
| --- | --- | --- |
| `ONEUPTIME_URL` | — | Required. Your OneUptime server. |
| `ONEUPTIME_RUNNER_ID` | — | Required. Shown at creation, with the key. |
| `ONEUPTIME_RUNNER_KEY` | — | Required. Shown once at creation; rotate by resetting it in the dashboard. |
| `ONEUPTIME_RUNNER_NAME` | — | Optional friendly name. |
| `ONEUPTIME_RUNNER_ENABLE_RUNBOOKS` | unset | Local override. Only `false` has an effect: it refuses runbook work on this host even when the dashboard grants it. |
| `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES` | unset | Local override, same rule: `false` refuses code-fix work even for a code repository that picks this Runner, or, on a global Runner, for the repositories on the Global Runner. |
| `ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS` | unset | Local override. Only `false` has an effect: it refuses AI remediation command work on this host even when the dashboard grants it. |
| `ONEUPTIME_KUBECTL_ALLOW_WRITES` | unset | Whether OneUptime AI may run kubectl **writes** (remediations) from this host. When set it fails closed: only `true` (any case) allows them; `false` and any other value refuse every non-read kubectl before it starts. Unset allows writes on an ordinary Runner, which OneUptime no longer sends kubectl, and refuses them on the legacy in-cluster Runner, whose chart always sets it from `aiAccess.remediation.enabled`. Reads are unaffected. |
| `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS` | unset | Whether OneUptime AI may run kubectl **node operations** from this host: cordon, uncordon, drain, taint, and label, annotate or patch on a Node. Parsed like `ONEUPTIME_KUBECTL_ALLOW_WRITES`: when set, only `true` (any case) allows them and any other value refuses them before kubectl starts; unset allows them on an ordinary Runner and refuses them on the legacy in-cluster Runner, whose chart sets it from `aiAccess.remediation.nodeOperations`. Nodes are cluster-scoped, so this switch — not the namespace list below — is what bounds them. Needs writes allowed; reads are unaffected. |
| `ONEUPTIME_KUBECTL_WRITE_NAMESPACES` | unset (cluster-wide) | Comma-separated namespaces kubectl writes may change; reads are never restricted. A write is judged by what it changes, the way kubectl reads it: a namespaced object by its namespace (`-n`, or the default namespace when `-n` is missing), and a write across all namespaces is refused; a Namespace object by its **name** (`label namespace X` changes `X`, whatever `-n` says), so only a listed namespace can be changed; any other cluster-scoped object (a PersistentVolume, StorageClass, IngressClass, ClusterRole, CRD, …) is outside every namespace and refused while this list is set (left to RBAC when it is empty). Node operations are not namespace-scoped: `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS` governs them. A custom resource is judged by `-n` (the Runner cannot look up its scope), even one whose name looks like a built-in cluster-scoped kind (`nodes.example.com`). |
| `ONEUPTIME_RUNNER_POD_NAMESPACE` | unset | The namespace this Runner's own pod runs in (earlier Kubernetes agent charts set it for their in-cluster Runner). kubectl writes into it are always refused, and so are writes to the Namespace object of that name; in-cluster a namespaced write with no `-n` counts as one. |
| `ONEUPTIME_RUNNER_CONCURRENCY` | `1` | Max runbook jobs executed at once. |
| `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` | `5000` | How often it asks for work. |
| `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` | `60000` | Liveness reporting cadence. |
| `PORT` | `3875` | Health and queue-depth metrics (used by KEDA when self-hosting). |

## Scoping and trust

A Runner's credential is **project-scoped**: it can only ever see and claim
work belonging to the project it was created in. Credentials for the systems
it operates on (kubeconfig, cloud CLI profiles, database passwords) live on
the Runner host and are never sent to OneUptime — runbook secrets are
injected into scripts at claim time and the stored script never holds
plaintext values.

A **global Runner** is one OneUptime runs for every project: the bundled one
(the `global-runner` service of Docker Compose, the `globalRunner` deployment
of the Helm chart, started with a fixed id and `GLOBAL_RUNNER_KEY`) and any a
master admin adds in **Admin Dashboard → Settings → Global Runners**. The
server tells a Runner it is global; nothing on the host can make it one. A
global Runner takes two kinds of work from every project that uses global
Runners, and nothing else:

- runbook JavaScript steps, each in a sandbox of its own that reaches the
  internet only, in a process started for that step alone, as a user of its
  own, with none of the Runner's key, settings or files
  (`Utils/JavaScriptSandbox`). The image installs the launcher that switches
  the step's process to its user setuid, run by the `node` group alone; a
  container started with `no-new-privileges`, or without the `SETUID` and
  `SETGID` capabilities, runs each step as the Runner's own user instead,
  still in a process of its own, and the Runner logs why. A step costs a
  process start (about 0.3 s) and about 130 MB while it runs;
- the AI code fixes of every code repository on the Global Runner (one that
  picks no Runner of its own in Code), written with the code agent's file
  tools alone. None of the repository's setup, build or test commands, and no
  command a model composes, ever runs on a global Runner: the pull request
  opens with verification shown as skipped, and the repository's own CI
  checks the change. It reaches Git servers on the internet only, over
  HTTPS, unless the server allows its private network (a self-hosted
  OneUptime). The server hands it a fix's details, and its repository's
  token, only for the run it claimed and only while it holds it.

It never runs Bash, SSH or kubectl steps, OneUptime AI's commands, or a step
that needs a credential.

On every Runner, the token a fix is handed for a GitHub repository reaches
that one repository only, and the Runner revokes it when the run ends
(`Utils/RepositoryTokenRevocation.ts`), however the run ended. A GitLab,
Forgejo, Gitea or Git repository is reached with its connection's own token,
which the Runner leaves alone. Earlier releases ran a separate shared Runner for
the code fixes (`ONEUPTIME_RUNNER_SHARED=true`); a Runner still started that
way says so and stops.

### AI remediation commands

Three separate switches must all be on before an AI-composed command can run,
and every one of them defaults to off: the project-level setting, the **Runs
AI Remediation Commands** toggle on this Runner, and the opt-in on each
individual AI rule. Turning any one of them off stops the work.

OneUptime AI composes no SSH command for a Runner: such a command reached
another host with a runbook credential, and runbook credentials were removed.
A host is fixed through its own AI agent, or by a runbook whose SSH step signs
in with a secret runbook variable. A command queued with a credential before
the upgrade is failed when a Runner claims it, saying why.

The Runner does not take the control plane's word for any of this. Before
executing, it re-checks its own capability grant and the built-in denylist of
destructive commands, so a compromised or misconfigured server still cannot
push forbidden work onto this host.

Revoking the capability in the dashboard takes effect on the next heartbeat —
within a minute by default — like every other capability.

Turning **Enable AI** off for the project stops a command this Runner has
already claimed: the job's heartbeat says to stop, and a command that has not
started yet does not start (its result says why). One that is already running
is left to finish, and its result is reported. A runbook's own steps are never
stopped this way.

### AI kubectl access

OneUptime AI runs kubectl through the cluster's Kubernetes AI agent or
through a Runner: read-only during investigations, policy-tiered changes
during remediations. This section covers kubectl on a Runner: the
deprecated in-cluster Runner of an earlier Kubernetes agent chart, the only
Runner OneUptime still sends a cluster's kubectl to. An ordinary Runner
reached a cluster with a Kubernetes runbook credential, and runbook
credentials were removed, so OneUptime fails such a command on any other
Runner, saying why. The Runner
re-checks every command itself before it starts: its own argv guard (no
credential, cluster, file or verbose-logging flags, and no `--overrides` or
`--override-type`, in any spelling kubectl accepts), the shared kubectl
policy, the write switch, the node switch and the namespace scope above.
The legacy in-cluster Runner reports that scope (`writeNamespaces`,
`podNamespace`, `allowNodeOperations`) when it registers and on every
heartbeat, and OneUptime applies the same scope when a fix is proposed or
approved, and again before it is enqueued, so a write that Runner would
refuse is refused there first rather than reaching it as a failed fix.
Whatever the cluster's mode, a drain, a taint or a `patch` of a Node never
runs without a human's approval (a patch can set, replace or clear the
Node's taints as surely as `kubectl taint` does), and `kubectl expose
--overrides` is refused outright: kubectl would create whatever object the
override describes, of any kind and in any namespace.
The legacy in-cluster Runner uses its pod's own ServiceAccount; any other
Runner uses the Kubernetes credential bound to it for the cluster.

kubectl runs with a closed environment: nothing from this host's environment
reaches it except `PATH`, plus the proxy settings (`HTTPS_PROXY`,
`HTTP_PROXY`, `NO_PROXY` and their lower-case forms) for a command that uses a
Kubernetes credential. Every command gets a private kubeconfig for its own
life, passed as both `--kubeconfig` and `KUBECONFIG`: the credential's, or —
on the in-cluster Runner — one written for the pod's own ServiceAccount, with
the API server from `KUBERNETES_SERVICE_HOST` and `KUBERNETES_SERVICE_PORT`,
the mounted CA certificate, and the path of the mounted token file (never the
token itself, so a rotated token keeps working). kubectl therefore never falls
back to a configuration of its own choosing; without it, an in-cluster
command dialled `localhost:8080` instead of the API server. If the pod has no
ServiceAccount token mounted, the Runner refuses the command before kubectl
starts. Its `HOME` is a private empty directory and kuberc preferences are
switched off, so no `~/.kube/config` or preferences file on this host can
change what a command does.

On a Runner that is not the legacy in-cluster one, kubectl writes (and node
operations) are allowed unless you set `ONEUPTIME_KUBECTL_ALLOW_WRITES` (or
`ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS`) to something other than `true` —
the Kubernetes credential you assign is what bounds them, together with
`ONEUPTIME_KUBECTL_WRITE_NAMESPACES` if you set it. Such a Runner reports
these limits on every heartbeat (`allowWrites`, `allowNodeOperations` and
`writeNamespaces`, with `inCluster` always `false`). It never reports a
cluster name or a pod namespace, so OneUptime never mistakes it for a
cluster's in-cluster Runner. OneUptime applies the namespace list and the
node switch when a fix is proposed or approved, and again before it is
enqueued, just as it does for the Kubernetes AI agent, so a write
outside them is refused before it reaches this host, and the refusal names
the variable to change here (`ONEUPTIME_KUBECTL_WRITE_NAMESPACES` or
`ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS`, then restart the Runner). The
Runner itself still checks every command, so some refusals appear only in
the command's result on the cluster's AI Logs page, not as a missing
setup step:

- a write other than a node operation, refused because
  `ONEUPTIME_KUBECTL_ALLOW_WRITES` is off;
- a write into the namespace named by `ONEUPTIME_RUNNER_POD_NAMESPACE`, if
  you set it on such a Runner;
- any refusal by a Runner running an older image, which reports no limits.

## Upgrading from the Runbook Agent

Your agent keeps working — the server still accepts the old
`/runbook-agent-ingest` endpoint, so an un-redeployed container does not break
when the server upgrades. It logs a notice naming the agent so you can see who
still needs moving.

To move one, redeploy it with the new image and variable names. **The id and
key do not change**: the dashboard row, its ownership, its assigned secrets and
its runbook history are all the same record, so this is purely a container
swap.

| Before | Now |
| --- | --- |
| `oneuptime/runbook-agent:release` | `oneuptime/runner:release` |
| `RUNBOOK_AGENT_ID` | `ONEUPTIME_RUNNER_ID` |
| `RUNBOOK_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `RUNBOOK_AGENT_POLL_INTERVAL_MS` | `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` |
| `RUNBOOK_AGENT_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_CONCURRENCY` | `ONEUPTIME_RUNNER_CONCURRENCY` |

The old image is no longer built, so it will not receive fixes — and only the
new one can execute the SSH and Kubernetes step types.

## What happened to the Runbook Agent and the AI Agent?

They merged into this one Runner: one image, one credential, one install, one
status page. The environment variables changed with the merge —
`RUNBOOK_AGENT_ID`/`RUNBOOK_AGENT_KEY` and `AI_AGENT_ID`/`AI_AGENT_KEY` are
replaced by `ONEUPTIME_RUNNER_ID`/`ONEUPTIME_RUNNER_KEY`. Existing agents keep
their rows and their runbook history; re-run the install command above with
the new variable names to upgrade a host.

The **Kubernetes AI agent** that the Kubernetes agent chart now runs is a
different thing, unrelated to that retired AI Agent: see
[The Kubernetes agent mode is deprecated](#the-kubernetes-agent-mode-is-deprecated).
