# Installation & Upgrades

How to install, upgrade, and uninstall the OneUptime Helm chart.

> New here? The [README Quick Start](../README.md#quick-start) is the fastest path. This page is the full reference.

## Prerequisites

- A Kubernetes cluster and [`kubectl`](../../../Docs/Kubernetes.md) configured to talk to it.
- [Helm 3](../../../Docs/Helm.md) installed.
- A hostname or IP address where OneUptime will be reachable.

If you plan to turn on KEDA autoscaling (`keda.enabled: true`) on a cluster that
has never had KEDA, read [KEDA Ops](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/Keda.md)
first — the bundled operator's CRDs have to reach the cluster before the chart's
`ScaledObject`s can, so the very first install takes one extra pass. Otherwise it
aborts with `no matches for kind "ScaledObject" in version "keda.sh/v1alpha1"`.
Autoscaling is off by default, so this does not apply to a stock install.

## 1. Create a `values.yaml`

Create a `values.yaml` file and set `host` to the domain name or IP address
people will use to open OneUptime, without `http://`, and `scale` to the size
to run:

```yaml
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`small` runs one pod of each service, for one team or a trial; `medium` runs
two of each, with autoscaling, for production; `auto` has the chart choose
between the two from your cluster's nodes. [Sizing](sizing.md) says what each
runs and how much telemetry it keeps. Without `scale`, each service runs one
pod with little CPU and memory, and the install notes say what that leaves
out.

OneUptime serves its own pages only at `host`: any other address is taken for
a status page's custom domain, and shows a page that says which `host` to set.

If people will open OneUptime on a port other than 80 (or 443 over HTTPS),
`host` includes it, as in `oneuptime.example.com:8080`: see
[Serve OneUptime on another port](#serve-oneuptime-on-another-port).

Keep `httpProtocol: http`, the chart's default, until people reach OneUptime
over HTTPS. Then set it to `https`, so OneUptime builds HTTPS links and keeps
its sign-in cookies on HTTPS:

```yaml
httpProtocol: https
```

## Or have configure.sh write it

`configure.sh` reads your cluster, asks what the Docker Compose installer
asks, and writes a commented `values.yaml` for steps 1 and 2:

```console
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

It asks for the address people open; how they reach OneUptime (the chart's
own load balancer, your ingress controller, your Gateway, or a port on every
node); where HTTPS ends (at the chart's gateway with a certificate from Let's
Encrypt, at your ingress controller or Gateway, or nowhere); the size;
databases of your own, if any; and whether a GitOps tool installs the chart.
Each question offers the answer that suits the cluster it read.

It reads the cluster of kubectl's current context, and changes nothing there:

- the nodes, to see which cloud they run on and what `scale: auto` would
  choose from them;
- whether a `LoadBalancer` Service gets an address there: a cloud's load
  balancers, MetalLB or Cilium;
- the ingress classes, Gateways and cert-manager's ClusterIssuers;
- the StorageClasses: when none is the default, it says so and offers those
  there are;
- the namespace's Pod Security level, and whether the cluster is OpenShift or
  GKE Autopilot;
- whether KEDA or CloudNativePG already runs there;
- what the address resolves to.

The values it writes say how people reach OneUptime and where TLS ends in
one word each, `exposure` and `tls` (see
[Exposure and TLS](configuration.md#exposure-and-tls)), with a comment on
each setting. It checks them with `helm template`, then prints the
`helm upgrade --install` command that installs OneUptime with them. It asks
for no password and writes none to a file. Databases of your own, and a
GitOps tool that renders the chart with `helm template`, need Secrets, and
for those it writes `oneuptime-secrets.sh`, the `kubectl create secret`
commands to run once before the first install.

To run it without questions, in CI for instance, set `ONEUPTIME_HOST` and
any other answer as a variable; `bash configure.sh --help` lists them:

```console
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

It needs `kubectl` and `helm`, and bash 3.2 or later, the `/bin/bash` of
macOS. Without a cluster it can reach, it writes the values from your answers
alone.

## 2. Pick a storage class, if your cluster has no default

The chart's PostgreSQL, ClickHouse and Valkey keep their data in volumes of
your cluster's default storage class. List the classes; the default is marked
`(default)`:

```console
kubectl get storageclass
```

Only when none is the default, add one to `values.yaml`:

```yaml
global:
  storageClass: "standard"
```

Without one, the volumes wait for a default class, and so do the databases.
`helm install` checks for you: when the cluster has no default class, it ends
with a warning that lists the classes, and the commands that make one the
default or install again with it named. To check, it lists the cluster's
StorageClasses, which belong to the cluster: when you may act in one
namespace alone, Kubernetes refuses, and `helm install` fails with
`storageclasses.storage.k8s.io is forbidden`. Then name a class as above, or
add `global.storageClassCheck: false`.

## 3. Install the chart

```console
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

`helm install` ends by printing the address to open, and the command that
prints the sign-up link that creates the admin account:

```console
echo "http://<host>/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Once the pods are running (`kubectl get pods`), open that link and sign up.
The first account becomes the admin of this OneUptime, and only a link that
holds the server's setup token can create it. To have OneUptime create the
account as it starts instead, set `firstAdmin`: see
[The admin account](configuration.md#the-admin-account). For the full list of
settings you can put in `values.yaml`, see the
[Configuration reference](configuration.md).

Installing with Argo CD instead? Add `gitops: argocd` to the values, so that
OneUptime's keys and database passwords are made once in the cluster rather
than anew on every render: see
[Argo CD and `helm template`](configuration.md#argo-cd-and-helm-template).

## On bare metal

The chart's gateway Service, `my-oneuptime-nginx`, is a `LoadBalancer`
Service, which a cloud gives an address. On bare metal, or any cluster
without a load balancer of its own, it shows `EXTERNAL-IP <pending>` until
something gives it one:

```console
kubectl get service my-oneuptime-nginx
```

Either:

- **Give it an address with MetalLB.** Install
  [MetalLB](https://metallb.io/installation/), then give the chart addresses
  on your nodes' network that nothing else uses, not even a node:

  ```yaml
  metalLb:
    ipAddressPool:
      enabled: true
      addresses:
        - 192.0.2.10/32
  ```

  The chart creates a MetalLB address pool of them, has MetalLB announce it,
  and the gateway Service takes its address from it. Point `host`'s DNS
  record at that address. See [MetalLB](configuration.md#metallb).
- **Or use a node port.** With `nginx.service.type: NodePort`, people reach
  OneUptime on a port of every node, from 30000 to 32767 by default: see
  [Serve OneUptime on another port](#serve-oneuptime-on-another-port). An
  ingress controller of your own also works: see
  [Use your own ingress controller](configuration.md#use-your-own-ingress-controller).

## Serve OneUptime on another port

The chart's gateway Service, `my-oneuptime-nginx`, listens on ports 80 and
443. To serve OneUptime on other ports, for example because something else in
your cluster already holds 80 and 443, set them under `nginx.ports`, and put
the HTTP port in `host` as well:

```yaml
# The address people type, with its port, without http://
host: oneuptime.example.com:8080

nginx:
  ports:
    http: 8080   # default 80
    https: 8443  # default 443
```

You need both:

- `nginx.ports.http` is the port the Service listens on. The gateway itself
  always listens on port 7849 in its pod, and the Service forwards your port
  to it. `nginx.ports.https` does the same for port 7850, where status pages
  on custom domains are served over HTTPS.
- `host` carries the port because OneUptime builds every link it sends from
  it: emails, invitations, password resets, single sign-on callbacks and
  status page links. Without `:8080` those links lead to port 80. The gateway
  and the app ignore the port when they compare a request's address with
  `host`, so OneUptime still tells its own address apart from a status page's
  custom domain.

Install or upgrade with these values. Helm then prints the address to open,
`http://oneuptime.example.com:8080`, and the Service's ports start with 8080:

```console
kubectl get service my-oneuptime-nginx
```

Before you settle on another port, check these:

- **A `NodePort` Service.** With `nginx.service.type: NodePort`, people reach
  OneUptime on the node port Kubernetes picks (from 30000 to 32767 by
  default), and the chart has no setting to choose it. Install, read the node
  port from `kubectl get service my-oneuptime-nginx` (`8080:31234/TCP` means
  31234), then set `host` to a node's address with that port, such as
  `host: 192.0.2.10:31234`, and upgrade.
- **An Ingress.** With `ingress.enabled: true`, people come in through your
  Ingress controller, on its ports, and the Ingress forwards them to
  `nginx.ports.http` by itself. Its rule is for `host` without the port,
  which Kubernetes refuses in a rule. See
  [Use your own ingress controller](configuration.md#use-your-own-ingress-controller).
  Gateway API routes (`gatewayApi.enabled: true`) do the same through a
  Gateway of yours: see [Use Gateway API](configuration.md#use-gateway-api).
- **Let's Encrypt.** Let's Encrypt checks that you own a name by connecting to
  it on port 80, so `ssl.provision: true` and certificates for status pages
  on custom domains work only while port 80 reaches the gateway. With
  `ssl.acme.dns01`, `host`'s name is checked with a DNS record instead: see
  [Order certificates from another ACME server, or over DNS](configuration.md#order-certificates-from-another-acme-server-or-over-dns).
  For HTTPS on
  another port, end TLS at a load balancer or proxy in front of OneUptime (see
  [HTTPS](configuration.md#https) and
  [Trusted proxies](configuration.md#trusted-proxies)), set
  `httpProtocol: https`, and put the HTTPS port in `host`, such as
  `host: oneuptime.example.com:8443`. Browsers then keep to HTTPS for that
  name on every port, so serve nothing else under it over plain HTTP.
- **Clients outside the cluster.** OpenTelemetry exporters, probes you run
  yourself and the Kubernetes agent chart (its `oneuptime.url`) use the same
  address with the port, such as `http://oneuptime.example.com:8080`.

## Upgrading

```console
# Refresh the chart repo
helm repo update

# Apply the upgrade
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Upgrade with your values file, or with `--reset-then-reuse-values` (Helm
3.14+) if you set values with `--set`. Not with `--reuse-values`: it keeps the
previous chart's defaults, its `image.tag` among them, so OneUptime stays on
the version it ran. When that happens, the upgrade's notes warn, name the
`image.tag` left behind and print the command that fixes it.

Upgrade one major version at a time. `helm upgrade` refuses to take a release
from 16.x straight to 18.x, and so does the migration Job, before it migrates
anything: each major version's migrations are written against the state the
one before it leaves. Take the latest chart of each major version in turn, and
let its migration Job finish before the next:

```console
# The chart's versions are OneUptime's
helm search repo oneuptime/oneuptime --versions

helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml --version <latest 17.x>
```

To skip one anyway, with a backup you have checked, set
`migrate.allowMajorSkip: true` for that upgrade, and back to `false` after it.

With the Enterprise Edition's backups set up and scheduled backups on, the
migration Job has PostgreSQL backed up before it migrates anything, and
migrates nothing until that backup has succeeded; an upgrade with no
migration to run takes none. The pods of the release that runs take the
backup, so OneUptime keeps serving meanwhile. With `migrate.hook: true`,
`helm upgrade` waits for the backup too: give it a `--timeout` that allows
for it. `migrate.preUpgradeBackup.timeoutMinutes` (60) bounds the wait, and
lengthens the Job's `activeDeadlineSeconds` when you set one. A backup that
fails, or is not done in time, fails the Job with the backup's error, and the
old pods keep serving. `migrate.preUpgradeBackup.skip: true` upgrades once
without it. The backup is the one to restore if you have to go back:
[The backup taken before an upgrade](https://oneuptime.com/docs/installation/upgrading#the-backup-taken-before-an-upgrade).

We release frequently — often several times a day — and upgrades within a
major version are usually safe. Always read the
[release notes](https://github.com/OneUptime/oneuptime/releases) and the
[Upgrade notes](upgrade-notes.md) before upgrading, since breaking changes are
documented there, and before each major version
[what it asks of you](upgrade-notes.md#major-versions).

Breaking changes ship in minor releases too. At the end of its notes,
`helm upgrade` lists the ones between the release the app ran and the one the
upgrade brings, newest release first, each with the title its release notes
give it, which says what to do. The list comes with the chart, so it needs no
route to GitHub. To read it before anything changes, run the upgrade with
`--dry-run=server` first:

```console
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml --dry-run=server
```

## Uninstalling

To remove the `my-oneuptime` release:

```console
helm uninstall my-oneuptime
```

`helm uninstall` leaves your data in the namespace on purpose. It keeps:

- the Secrets that hold OneUptime's keys and the database passwords:
  `my-oneuptime-secrets` (the encryption key, the cluster key and the probe
  keys), `my-oneuptime-postgresql`, `my-oneuptime-clickhouse` and
  `my-oneuptime-valkey`, and `my-oneuptime-valkey-queue`,
  `my-oneuptime-postgresql-cnpg-superuser`, `my-oneuptime-clickhouse-altinity`
  and `my-oneuptime-altinity-clickhouse-operator` when you turned those on;
- the databases' volumes: `data-my-oneuptime-postgresql-0`, and the others
  named `data-my-oneuptime-...`.

A later `helm install my-oneuptime` in the same namespace picks up where the
last one stopped. It reuses the kept keys and passwords, so the databases
accept OneUptime again and it reads what it stored. Its install notes name the
Secrets it reused.

Back up the encryption key before you uninstall, and keep the copy outside
the cluster. Without it, nothing OneUptime encrypted can be read, nobody can
sign in with a password, and every API, probe and ingestion key stops working
([Keep your keys](https://oneuptime.com/docs/installation/kubernetes#keep-your-keys)):

```console
kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.encryption-secret}' | base64 --decode
```

To start fresh instead, with new keys and empty databases, delete the kept
Secrets and the volumes together after the uninstall. Deleting only the
Secrets locks the next install out of the kept databases, and deleting a
volume deletes its data for good:

```console
kubectl delete secret --ignore-not-found my-oneuptime-secrets \
  my-oneuptime-postgresql my-oneuptime-clickhouse my-oneuptime-valkey my-oneuptime-redis \
  my-oneuptime-valkey-queue my-oneuptime-postgresql-cnpg-superuser \
  my-oneuptime-clickhouse-altinity my-oneuptime-altinity-clickhouse-operator
kubectl get pvc -o name | grep -E '/data-my-oneuptime-(postgresql|clickhouse-shard0|clickhouse-keeper|valkey|valkey-queue|vllm)-[0-9]+$' | xargs kubectl delete
```

With CloudNativePG or the Altinity operator, the database is kept too, as
below: delete its `Cluster` or `ClickHouseInstallation`, and the
ClickHouseInstallation's volumes, as [Databases](databases.md) says.

> **Heads up:** if you enabled a bundled operator (CloudNativePG or Altinity),
> `helm uninstall` keeps the database itself (the chart marks it
> `helm.sh/resource-policy: keep`), but it can remove the operator's
> cluster-scoped CRDs, and deleting a CRD deletes every database of it. Back up
> first. See [Databases](databases.md) for details.
