<!-- markdownlint-disable MD033 -->
<h1 align="center"><img alt="oneuptime logo" width=50% src="https://oneuptime.com/img/OneUptimePNG/7.png"/></h1>
<!-- markdownlint-enable MD033 -->

# OneUptime Helm Chart

OneUptime is an open-source observability platform. It checks that your
websites, APIs and servers work, collects the logs, metrics and traces your apps
send, pages whoever is on call when something breaks, and tells your customers
on a status page. This Helm chart runs all of OneUptime on Kubernetes.

- **Website:** [oneuptime.com](https://oneuptime.com)
- **Video tutorial:** [youtu.be/Ho5WyPHExTU](https://youtu.be/Ho5WyPHExTU)

## Quick Start

1. **Create a `values.yaml`** and set your host, the domain name or IP
   address people will use to open OneUptime, without `http://`, and the
   size to run:

   ```yaml
   host: oneuptime.example.com
   # One team: small.
   # Production: medium.
   scale: small
   ```

   `medium` runs two of each service, with autoscaling; `auto` has the chart
   choose between the two from your nodes (see
   [Sizing with One Flag](#sizing-with-one-flag-scale)).

   An IPv6 address goes in brackets, and in quotes so YAML reads it as text:
   `host: "[2001:db8::1]"`. The chart refuses a host OneUptime cannot be
   opened at, such as `oneuptime,example.com`, and says what to set.

   Keep `httpProtocol: http`, the chart's default, until people reach
   OneUptime over HTTPS, then set `httpProtocol: https`. The chart uses your
   cluster's default storage class; set `global.storageClass` only when it
   has none (`kubectl get storageclass` lists them).

   Or have `configure.sh` write the file: it reads your cluster, asks how
   people reach OneUptime, where HTTPS ends and the size, and writes a
   commented `values.yaml` the chart takes
   ([Or have configure.sh write it](docs/installation.md#or-have-configuresh-write-it)):

   ```console
   curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
   bash configure.sh
   ```

2. **Install the chart:**

   ```console
   helm repo add oneuptime https://helm-chart.oneuptime.com/
   helm install my-oneuptime oneuptime/oneuptime -f values.yaml
   ```

3. **Open OneUptime** with the sign-up link that creates its admin account,
   once the pods are running: `helm install` prints the command that reads
   it. Only that link, which holds the server's setup token, can create the
   first account, which becomes the admin of this OneUptime. Or set
   `firstAdmin`, and OneUptime creates the account as it starts (see
   [The admin account](docs/configuration.md#the-admin-account)).

4. **Finish setting up the server** at `/admin/setup`: email, then SMS and
   calls, each with a test. Until then OneUptime cannot email or page anyone.
   The [Self-Hosting Guide](https://oneuptime.com/docs/installation/self-hosting-guide)
   walks every step, from here to a test page. Or set them in your values:
   `email`, and `twilio` for SMS and calls, with `twilio.callVoice` for the
   voice calls speak with and `twilio.letProjectsChooseCallVoice` to let each
   project choose its own (see
   [SMS and calls](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#sms-and-calls-twilio)).

That's the whole happy path. For details, prerequisites, and upgrades, see the
[Installation guide](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/installation.md).

## Sizing with One Flag (`scale:`)

To size OneUptime for production without hand-tuning dozens of values, pass a
single `scale` profile (`small`, `medium`, `large`, or `petabyte`):

```console
helm upgrade --install my-oneuptime oneuptime/oneuptime \
  --set host=oneuptime.example.com \
  --set httpProtocol=https \
  --set scale=medium
```

| Profile | Target Footprint | What it turns on automatically |
|---|---|---|
| `small` | ~4-6 vCPU / 8-12 GiB RAM | Dedicated `worker`, Burstable resource requests/limits on every workload, auto-tuned PostgreSQL memory. No `telemetryWriter`: one worker that does not autoscale keeps ClickHouse's inserts bounded already (set `telemetryWriter.enabled: true` to run it anyway). |
| `medium` | ~16+ vCPU / 32+ GiB RAM | The `telemetryWriter` tier, which keeps ClickHouse's inserts at a fixed count as the workers autoscale, the `criticalWorker` tier, which runs on-call paging and the probes' results apart from telemetry, two replicas of each stateless service, PodDisruptionBudgets, HPA (`minReplicas: 2`), PgBouncer with pool math divided across replicas, 2 GiB ClickHouse mark cache, Valkey I/O threads. The databases stay single pods: see `highAvailability` below. |
| `large` | ~64+ vCPU / 160+ GiB RAM | Dedicated stateless `ingest` tier (`APP_ROLE=ingest`), `3-4` replicas per tier, `max_connections=1000`, 3x PgBouncer, 5 GiB ClickHouse mark cache, 1 TiB ClickHouse storage. |
| `petabyte` | ~160+ vCPU / 512+ GiB RAM | `4-8` replicas per tier, 16 GiB app/worker pods with lifted `NODE_MAX_HEAP_MB`, 64 GiB Postgres/ClickHouse sizing, 10 GiB ClickHouse mark cache (pair with `highAvailability: true` and S3 cold tiering). |

Every explicit value in your `values.yaml` or `--set` flags always overrides the
profile. Leave `scale` empty (`""`, the default) for the stock single-replica
defaults: each service requests a little CPU and memory, and each but home,
PostgreSQL and ClickHouse gets a memory limit (see
[Resources](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#resources)).
The install notes then say what that leaves out, and the command that
chooses a profile.

`scale: auto` has the chart choose `small` or `medium` from your cluster's
nodes when it installs, and keep that choice on every upgrade. `helm template`
(Argo CD) cannot see the nodes, so there it runs `small` (see
[Sizing](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/sizing.md#let-the-chart-choose-scale-auto)).

No profile makes the databases highly available: PostgreSQL, ClickHouse and
Valkey run one pod each. On a new install, `--set highAvailability=true` runs
PostgreSQL on CloudNativePG (a primary and two standbys) and ClickHouse on the
Altinity operator (two replicas and a three-node Keeper), with the queue
Valkey; the cache Valkey stays a single pod (see
[High availability](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/databases.md#high-availability)).

## Documentation

The docs are split into focused guides:

| Guide | What's inside |
|-------|---------------|
| [Installation & Upgrades](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/installation.md) | Prerequisites, install, upgrade, and uninstall. |
| [Configuration reference](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md) | Every `values.yaml` setting, grouped by topic. |
| [Databases](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/databases.md) | PostgreSQL, Valkey, and ClickHouse — built-in, external, and HA operators. |
| [Local AI with vLLM](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/ai-vllm.md) | Run local LLMs in-cluster for OneUptime's AI features. |
| [Custom domains](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/custom-domains.md) | Custom status page domains and Let's Encrypt. |
| [Production checklist](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/production-checklist.md) | What every install needs before real traffic, then high availability and scaling when you need them. |
| [Sizing](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/sizing.md) | What each `scale` profile runs, a report of what your configuration runs, and when to move up. |
| [Troubleshooting](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/troubleshooting.md) | Diagnose performance and health issues. |
| [Releases & upgrade notes](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/upgrade-notes.md) | Release cadence, what each major version asks of you, breaking changes, and chart dependencies. |
| [Move OneUptime](https://oneuptime.com/docs/installation/move) | Move a Docker Compose install or another cluster's release onto this chart, with its data and its keys: `npm run export-helm-values` writes the values from `config.env`. |

### Database migration runbooks

- [PostgreSQL: Standalone → CloudNativePG operator](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/MigratePostgresStandaloneToOperator.md)
- [ClickHouse: Standalone → Altinity operator](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md)

## Community vs. Enterprise

| Edition            | Best for                                             | Included                                                                                             | Requirements  |
|--------------------|-------------------------------------------------------|------------------------------------------------------------------------------------------------------|---------------|
| Community Edition  | Getting started, small self-hosted deployments        | The OneUptime platform, including SAML and OIDC single sign-on, Apache-2.0 licensed.                 | None          |
| Enterprise Edition | Regulated industries, teams with strict compliance    | Everything in the Community Edition plus the enterprise features (SCIM, audit logs, team compliance, instance health dashboards), licensed under the OneUptime Enterprise License; custom features and roadmap input; a dedicated engineer with 1-hour priority phone support; custom data residency and retention; private cloud or SaaS with annual invoicing. | Valid license |

Select the edition with `image.type` (`community-edition` or
`enterprise-edition`) — see the [Configuration reference](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#images).
`enterprise-edition` runs the Enterprise Edition images: the same tags with an
`enterprise-` prefix. Production use of the Enterprise Edition requires a
subscription under the OneUptime Enterprise License. An install with no
license, or one holding a license whose expiry was never recorded, runs as a
14-day trial, which is for evaluation. After the trial (or 30 days after a
license expires), until a license is activated, SCIM and audit logging stop:
your identity provider's SCIM requests are refused and audit logging stops
recording. Enterprise configuration becomes read-only and the enterprise admin
dashboards are locked too. Single sign-on (SAML, OIDC and "Require SSO to
sign in") is part of both editions and does not depend on the license.
Everything resumes, without a restart, as soon as a license is activated, and
core monitoring is never affected.

## Uninstalling

```console
helm uninstall my-oneuptime
```

See [Installation & Upgrades](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/installation.md#uninstalling) for caveats
(especially if you enabled a bundled database operator).

## Contributing

We <3 contributions big and small.
[github.com/OneUptime/helm-chart](https://github.com/OneUptime/helm-chart) is the
read-only release repository. Please direct contributions to
[github.com/OneUptime/oneuptime](https://github.com/OneUptime/oneuptime).
