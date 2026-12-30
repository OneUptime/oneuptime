# Helm Chart for OneUptime

[Read Docs here](Public/oneuptime/README.md)

## Tests

Everything runs on every PR, in the `helm-test` job of the "Common Jobs"
workflow. One command runs the same set locally:

```
npm run test-helm-chart-all
```

That is [`Tests/run.sh`](Tests/run.sh), which walks the suites in
[`Tests/suites`](Tests/suites) cheapest-first, installs whatever tooling is
missing (helm, helm-unittest, kubectl, kind), and gives the cluster-backed
suites one shared KinD cluster that it deletes at the end. A failing suite does
not stop the others, so one run tells you everything that is broken.

The suites run the helm-unittest version pinned in
[`Tests/lib/harness.sh`](Tests/lib/harness.sh), and only that one: what an
assertion checks differs between versions (0.5.1 ignored `errorPattern`, and
could not check a `values.schema.json` refusal's message at all). The harness
installs it without `helm plugin install`, whose install hook downloads the
plugin from GitHub's release CDN with no retry (that remains the fallback on a
platform with no pin). It takes the release tarball whose sha256 is pinned in
the harness, keeps it in `${XDG_CACHE_HOME:-~/.cache}/oneuptime/helm-unittest`
(or `HELM_UNITTEST_CACHE_DIR`), and unpacks it into a plugin directory of its
own there, so only the first run downloads anything and a helm-unittest you
installed yourself is never used or touched; CI keeps that directory in the
Actions cache. It runs with `--strict`, so a misspelt key in a suite or a test
fails the run. To bump `HELM_UNITTEST_VERSION`, add the new version's digests
to `harness_unittest_sha256` in the same change — the helm-test job fails
until you do, and so does the unit suite anywhere it has to install the
plugin — and check the keys each assertion reads in
[`Tests/Ops/HelmUnittestAssertions.test.js`](../Tests/Ops/HelmUnittestAssertions.test.js),
which fails until it is told about the new version.

A test that expects the render to fail holds the whole message with
`failedTemplate: errorMessage:`, a `values.schema.json` refusal's too (Helm's
message, every line of it). Never `errorPattern`, which passes for any message
that merely contains it, and never a bare `failedTemplate: {}`, which passes
for any failure at all; `HelmUnittestAssertions.test.js` refuses both.

| Suite               | Needs a cluster | What it covers                                                                       |
| ------------------- | --------------- | ------------------------------------------------------------------------------------ |
| `lint`              | no              | `helm lint` over the `oneuptime` and `kubernetes-agent` charts                        |
| `unit`              | no              | the helm-unittest suites in [`Public/oneuptime/tests`](Public/oneuptime/tests) and [`Public/kubernetes-agent/tests`](Public/kubernetes-agent/tests) |
| `assertions-can-fail` | no            | the pinned helm-unittest fails a wrong `errorMessage` and a wrong `errorPattern`, for a template's `fail` and a schema refusal alike, and `--strict` refuses a misspelt key; and with a wrong message planted in every refusal of both charts' suites, each test that holds one fails, and no other; and every negated assertion (`notExists`, `notContains`, `not: true` and the rest), which helm-unittest passes on a template that renders nothing, has a document to check: with a probe put before each one in a copy of each chart, every test still passes |
| `extra-values`      | no              | `extraEnv`/`extraVolumes`/`extraVolumeMounts` reach every workload the chart renders, and no more |
| `vapid-existing-secret` | no          | with `vapid.existingSecret`, every workload given the VAPID private key reads it from that Secret and none as a plain value; without it the render does not change |
| `twilio-environment` | no             | with `twilio.accountSid`, every workload that runs the server's code gets the server's Twilio account as the `GLOBAL_TWILIO_` variables, its auth token from the values or from `twilio.existingSecret` and never both; without it the render does not change; a block nothing would read, an account without its token and a wrong shape are refused |
| `email-environment` | no              | with `email.serverType`, every workload that runs the server's code gets the server's email settings as the `GLOBAL_EMAIL_` variables the app reads, the one password or key they read from the values or from `email.existingSecret` and never both; without it the render does not change; a block nothing would read, settings without the password or key they read, a Secret nothing reads and a wrong shape are refused |
| `air-gapped`        | no              | the air-gapped installs the website shows ([`Tests/air-gapped-values.yaml`](Tests/air-gapped-values.yaml), and [`Tests/kubernetes-agent-air-gapped-values.yaml`](Tests/kubernetes-agent-air-gapped-values.yaml) for the agent chart): every image from the customer's registry, the pull secret on every pod the chart defines, the update check and the daily check-in off, no public nameserver for a probe, and probes and webhooks allowed to reach private addresses; without `imagePullSecrets` the chart writes none |
| `iron-bank`         | no              | the install that runs OneUptime from Iron Bank ([`IronBank/values.yaml`](../IronBank/values.yaml)): every image from Registry1, the pull secret on every pod, each datastore as its image's user |
| `marketplace`       | no              | the AWS, Microsoft and Google Cloud Marketplace editions [`Marketplace/build.py`](Marketplace/build.py) makes of the chart, and the Kubernetes agent's Amazon EKS add-on: its unit tests, then each edition rendered and checked the way that marketplace checks it at submission |
| `secrets-lifecycle` | yes             | installs and upgrades the chart for real, to cover Secret handling across an upgrade, and across `helm uninstall` and a new install under the same name; and runs the hook that makes the keys in the cluster under `gitops: argocd`, as its own ServiceAccount |
| `keda-bootstrap`    | yes             | the KEDA CRD bootstrap and the `keda.install` / `keda.enabled` split, against a real API server |
| `gitops-revert`     | yes (opt-in)    | Argo CD, Flux and Helm against the kubectl fixes OneUptime AI makes: which fixes each one puts back to what git (or the chart) declares, and how fast, and the ownership markers OneUptime reads to tell (`packages/Common/Utils/AiRemediation/GitOpsOwnership.ts`) |
| `iron-bank-install` | yes (opt-in)    | installs the chart with those values and checks that it works on Iron Bank's datastores; needs a Registry1 account, and runs in the Iron Bank Preflight workflow |
| `cost-engine-metrics` | yes (opt-in)  | Kubecost 2, Kubecost 3 and OpenCost from their own charts: what each of their Services answers at `/metrics` and `/model/metrics`, where this checkout's cost agent says each one's price metrics are when `cost.engine.url` names it (`/scrape-targets`, behind the Service the agent chart renders), that the cost-engine job the agent chart renders scrapes price series from each in the collector it pins, and, from the chart's own default install beside them, the prices of the engine its agent reads rather than the bundled OpenCost's; the Prometheus each engine reads, which the agent finds for memory peaks, and the peaks it reads there (Kubecost 3 reads none); where each engine's prices come from, Kubecost 3's included; and a shipment reaching a stand-in for OneUptime with its peaks; needs Docker, node and npm, pulls about 2.5 GB of images, and waits for Kubecost 3 to collect the cluster (about twenty minutes) |

Run one suite, or keep the cluster around to poke at a failure:

```
bash HelmChart/Tests/run.sh lint unit
KEEP_CLUSTER=true bash HelmChart/Tests/run.sh secrets-lifecycle
```

`npm run test-helm-chart` runs just the `unit` suite, on the pinned
helm-unittest — it needs no cluster and no Docker, so it is the quick loop
while editing templates.
The cluster-backed suites exist because those unit tests render without an API
server. `secrets-lifecycle` needs one because `lookup` reads nothing without
it but what a unit test fakes; the behaviour `templates/secrets.yaml` is there
for — an upgrade, or an install after `helm uninstall`, must *not* rotate a
secret it already generated — can only be asserted against a real cluster.
So can what the API server makes of the Secrets the `gitops: argocd` hook
writes, and what the hook's Role lets it do: the suite runs the hook's script
with this machine's kubectl, as the hook's ServiceAccount, rather than pull
its image.
`keda-bootstrap` needs one because Helm resolves a rendered manifest against the
API server before applying it, and `helm template` uses a fake client that never
does: the chart's first install with KEDA autoscaling was impossible for months
while lint, unit tests and `helm template` all stayed green. Neither suite waits
on a pod, so no images are pulled.

Adding a suite: drop it in `Tests/suites`, source `lib/harness.sh` for the
assertions and the cluster, end with `harness_report`, and list it in
`ALL_SUITES` in `run.sh` (the runner fails if a suite file is not listed, so it
cannot go unnoticed).

A suite that measures other tools rather than this repository's charts, and
pulls their images and waits out their timers to do it, goes in
`OPT_IN_SUITES` instead: it is never run by default, so not in the helm-test
job, only when named (`bash HelmChart/Tests/run.sh gitops-revert`).
`gitops-revert` takes about ten minutes; its own workflow
(`.github/workflows/test.gitops-revert.yaml`) runs it when it, or what it runs
on, changes. It reads results off a KinD cluster it changes freely, so it
points kubectl at a kubeconfig of its own for that cluster - never the one
your shell uses.

Not part of the `helm-test` job: `Tests/index.sh`, the full end-to-end install
that pulls every image and waits for all pods to become ready. It installs
OneUptime behind ingress-nginx, with the values `configure.sh` writes for that
and the ones the chart's `docs/configuration.md` shows for OTLP over gRPC, and
uses it through the ingress alone, from outside the cluster
(`Tests/lib/way-in.sh`): it signs up an account, opens a WebSocket, sends
telemetry over gRPC, a batch of logs and a large upload, and checks that
OneUptime sees the address they come from. Then it uninstalls, installs again
under the same name, behind Envoy Gateway this time, waits again, and does the
same with the account made before: the new install has to keep the old one's
keys and database passwords to let it in.

## Subcharts

The `oneuptime` chart installs KEDA, CloudNativePG and the Altinity ClickHouse
operator as subcharts, from the `dependencies:` of its `Chart.yaml`, and keeps
their archives in `charts/`. When you change a dependency there (its version,
repository or `condition`), run `helm dependency update HelmChart/Public/oneuptime`
and commit the new `Chart.lock` with the archives it leaves in `charts/`. Helm's
lock digest covers every field of every dependency, so a stale lock makes
`helm dependency build` refuse the chart, for anyone who restores the subcharts
from it (`helm pull --untar` of the published chart packages the same lock).
[`Tests/Ops/HelmChartLock.test.js`](../Tests/Ops/HelmChartLock.test.js) fails
until the lock matches.

The chart's partials, the named templates (`_*.tpl`) its templates include,
are a library subchart of their own: `charts/oneuptime-partials`, kept
unpacked in `charts/` and listed in `Chart.yaml` with no repository. Helm keeps
each release in a Secret, which Kubernetes refuses past 1 MiB, with every
template and file of the chart in it but none of its subcharts, so the
partials are in no release (#13471). They render as they did, since each
template calls them with its own values, release and files. Put a new partial
in `charts/oneuptime-partials/templates/`, never in `templates/`:
[`Tests/Ops/HelmChartPartialsLibrary.test.js`](../Tests/Ops/HelmChartPartialsLibrary.test.js)
fails otherwise, and
[`Tests/Ops/HelmReleaseSecretSize.test.js`](../Tests/Ops/HelmReleaseSecretSize.test.js)
holds each release to its budget.

## Marketplace editions

Self-hosted OneUptime Enterprise is also sold on AWS Marketplace (Amazon EKS),
Microsoft Marketplace (AKS) and Google Cloud Marketplace (GKE), billed per user
by the hour through the marketplace. Each edition is built from this chart by
[`Marketplace/build.py`](Marketplace/build.py) at release time; see
[Marketplace/README.md](Marketplace/README.md) and the release runbook,
[self-hosted-marketplace.md](../Docs/releasing/self-hosted-marketplace.md).

The Kubernetes agent (`Public/kubernetes-agent`) is on AWS Marketplace too, free,
as an Amazon EKS add-on: `build.py --marketplace aws-eks-addon` builds it from
the agent chart, and the same runbook says how it is released.

## Database migration guides

Moving an existing install from a standalone database to its bundled operator:

- [PostgreSQL: Standalone → CloudNativePG operator](Docs/MigratePostgresStandaloneToOperator.md)
- [ClickHouse: Standalone → Altinity operator](Docs/MigrateClickhouseStandaloneToOperator.md)

## Scaling guides

Autoscaling the queue-driven tiers:

- [KEDA: the two flags, the CRD bootstrap, and an externally managed KEDA](Docs/Keda.md)

Scaling an operator-managed (Altinity) ClickHouse:

- [ClickHouse: Adding shards (horizontal scale)](Docs/IncreaseClickhouseShards.md)
- [ClickHouse: Adding replicas (HA)](Docs/IncreaseClickhouseReplicas.md)

## Local models

- [vLLM: run local models in-cluster for OneUptime AI features](Docs/Vllm.md)
