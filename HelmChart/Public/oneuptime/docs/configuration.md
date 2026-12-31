# Configuration Reference

Every configurable value in the OneUptime chart, grouped by topic. Set these in
your `values.yaml` (see [Installation](installation.md)). For the full, always
up-to-date list see [`values.yaml`](../values.yaml).

🚨 = you almost always need to change this for a real deployment.

## Core / required

| Parameter          | Description                                                                                     | Default         | Change |
|--------------------|-------------------------------------------------------------------------------------------------|-----------------|:------:|
| `global.storageClass` | Storage class used for all persistent volumes.                                               | `nil`           | 🚨 |
| `global.storageClassCheck` | When no storage class is named for the databases' volumes, `helm install` lists the cluster's StorageClasses and warns when none is the default, as the volumes would wait for one. Set `false` when you may act in one namespace alone: Kubernetes refuses that list, and the install fails. See [Pick a storage class](installation.md#2-pick-a-storage-class-if-your-cluster-has-no-default). | `true` |    |
| `host`             | Primary hostname served by OneUptime (used for routing and certificates): a domain name or an IP address, with `:port` when people open it on one. An IPv6 address goes in brackets, and in a values file in quotes too: `host: "[2001:db8::1]"`, or `"[2001:db8::1]:8080"`. The chart refuses a host OneUptime cannot be opened at, with the value to set: an IPv6 address without brackets, a web address instead of the address alone, a port that is not a number from 1 to 65535, or a name with a character no domain name has, such as `oneuptime,example.com`. See [Serve OneUptime on another port](installation.md#serve-oneuptime-on-another-port). | `localhost`     | 🚨 |
| `httpProtocol`     | Set to `https` when people reach OneUptime over HTTPS (TLS at the chart's nginx or at a proxy in front of it), otherwise `http`. See [HTTPS](#https). `tls` sets it for you. | `http`          | 🚨 |
| `exposure`         | How people reach OneUptime: `loadBalancer`, `ingress` (your ingress controller), `gateway` (your Gateway, of Gateway API) or `nodePort`. It turns on the Ingress or the routes, and sets the gateway Service's type and `trustedProxyHops`, unless you set them. Empty: those values decide. See [Exposure and TLS](#exposure-and-tls). | `""` |    |
| `tls`              | Where TLS ends: `letsEncrypt` (at the chart's gateway, with a certificate for `host` from Let's Encrypt), `external` (at your ingress controller, Gateway, load balancer or CDN) or `none`. It sets `httpProtocol` and `ssl.provision`. Empty: those values decide. See [Exposure and TLS](#exposure-and-tls). | `""` |    |
| `ssl.provision`    | Auto-provision a Let's Encrypt certificate for the primary host (needs public ports 80 & 443).  | `false`         |    |
| `ssl.trustedCaBundle.pem`, `.existingConfigMap`, `.existingSecret`, `.key` | Your own certificate authorities, which OneUptime then trusts besides the public ones: for an SMTP relay, an SSO provider, a webhook, a monitored site or a proxy that inspects TLS. Set one of the first three. See [Trust your own certificate authority](#trust-your-own-certificate-authority). | `""`, key `ca.crt` |    |
| `ssl.skipVerification` | `true` turns off the check of every server certificate OneUptime connects to, so anyone on the network can read and change what it sends. Give your certificate authority in `ssl.trustedCaBundle` instead. | `false`         |    |
| `oneuptimeSecret`  | Value used for `ONEUPTIME_SECRET`, the cluster key OneUptime's own services present to each other. Leave it empty for a generated one, or set a long random string. A value the repository ships (`secret`, a `please-change-this` placeholder) is refused. The bundled global Runner never holds it. | `nil`           |    |
| `encryptionSecret` | Value used for `ENCRYPTION_SECRET`. Set to a long random string in production.                   | `nil`           |    |
| `gitops`           | `argocd` when Argo CD installs the chart: a hook Job makes the keys and database passwords in the cluster, and the migrate Job is an Argo CD `Sync` hook. See [Argo CD and `helm template`](#argo-cd-and-helm-template). | `""`            | 🚨 with Argo CD |
| `global.clusterDomain` | Kubernetes cluster domain.                                                                   | `cluster.local` |    |
| `nodeEnvironment`  | `NODE_ENV` and `ENVIRONMENT` of every OneUptime pod. Leave as `production` unless doing local development. | `production`    |    |
| `logLevel`         | One of `INFO`, `WARN`, `ERROR`, `DEBUG`.                                                         | `INFO`          |    |
| `app.logLevel`, `worker.logLevel`, `criticalWorker.logLevel`, `telemetryWriter.logLevel`, `ingest.logLevel`, `globalRunner.logLevel`, `probes.<name>.logLevel` | One service's own `LOG_LEVEL`, so DEBUG for the worker rolls the worker alone. Empty follows `logLevel`. To log more for a while without a rollout, raise one service's level in the Admin Dashboard instead: **OneUptime Health > Diagnostic Logs**. A `LOG_LEVEL` in `extraEnv` or the service's own `extraEnv` wins over it, and over `logLevel`: the notes and **OneUptime Health** name the pods where it does. | `nil`           |    |
| `logFormat`        | `text`: each line starts with its time, level and request reference. `json`: one JSON object a line. | `text`          |    |

## Application secrets

`ONEUPTIME_SECRET`, `ENCRYPTION_SECRET` and `REGISTER_PROBE_KEY` can be supplied
in three ways, in this order of precedence:

1. Inline, via `oneuptimeSecret` / `encryptionSecret` / `registerProbeKey`.
2. From a Kubernetes Secret you manage yourself, via the `externalSecrets`
   block below. Leave the inline values blank when you use this.
3. Not at all — the chart then generates a random 32-character value into its
   own `<release>-secrets` Secret on install and keeps it across upgrades.
   With Argo CD, set `gitops: argocd` so that it is made in the cluster
   instead: see [Argo CD and `helm template`](#argo-cd-and-helm-template).

A key set inline is kept in `<release>-secrets` too, and every pod reads it
from there, as it reads a generated one. No Deployment, StatefulSet, Job or
CronJob spec holds it, so whoever can read those and not Secrets (Kubernetes'
`view` role, `kubectl describe`, Argo CD's UI) cannot read the key. The same
goes for each probe's `key`, `globalRunner.key` and the secret of ClickHouse's
cold tier (see [Databases](databases.md#s3--gcs--azure-cold-tiering)). A pod
that reads such a key restarts when you change it, as it did while the key was
in its spec. With `migrate.hook: true`, the migrate Job of an upgrade runs
before Helm writes `<release>-secrets`, so it reads the keys it takes
(`oneuptimeSecret`, `encryptionSecret`, `globalRunner.key`) from
`<release>-migrate-keys`, a Secret Helm makes just before the Job and deletes
once the upgrade's hooks succeed. `helm uninstall` leaves `<release>-secrets`
in place, with the keys set inline in it: delete it yourself if you want them
gone, once you no longer need the encrypted data or the keys.

| Parameter                                              | Description                                                       | Default |
|--------------------------------------------------------|-------------------------------------------------------------------|---------|
| `externalSecrets.oneuptimeSecret.existingSecret.name`  | Name of an existing Secret holding `ONEUPTIME_SECRET`.             | `nil`   |
| `externalSecrets.oneuptimeSecret.existingSecret.passwordKey` | Key inside that Secret.                                      | `nil`   |
| `externalSecrets.encryptionSecret.existingSecret.name` | Name of an existing Secret holding `ENCRYPTION_SECRET`.            | `nil`   |
| `externalSecrets.encryptionSecret.existingSecret.passwordKey` | Key inside that Secret.                                     | `nil`   |
| `externalSecrets.registerProbeKey.existingSecret.name` | Name of an existing Secret holding `REGISTER_PROBE_KEY`.           | `nil`   |
| `externalSecrets.registerProbeKey.existingSecret.passwordKey` | Key inside that Secret.                                     | `nil`   |

Keys served by `externalSecrets` are not written into the chart-managed
`<release>-secrets` Secret at all — pods read them straight from your Secret, so
`helm diff` no longer reports them as changing on every render.

If you were already using `externalSecrets` before this change, the copies the
chart used to generate stay behind in the live `<release>-secrets` Secret: Helm
patches the `stringData` field, and the API server has already folded the old
values into `data`, so dropping a key from the template does not delete it from
the object. Nothing reads them, so leaving them is harmless. To clear them out:

```
kubectl patch secret <release>-secrets -n <namespace> --type=json \
  -p '[{"op":"remove","path":"/data/oneuptime-secret"},
       {"op":"remove","path":"/data/encryption-secret"},
       {"op":"remove","path":"/data/register-probe-key"}]'
```

Remove only the keys you actually serve via `externalSecrets`. Deleting them is
not free: if you later drop the `externalSecrets` block, the chart generates a
brand-new value for any key that is no longer in `<release>-secrets`, and a new
`ENCRYPTION_SECRET` means existing encrypted data can no longer be read. Leaving
the old copies in place is the safer default — an install that adopted
`externalSecrets` after running on chart-managed secrets had to copy its
`ENCRYPTION_SECRET` into its own Secret to keep its data readable, so the
retained copy is the same value and switching back picks it up again.

If your install used `externalSecrets` from day one, the retained copies are
values no pod ever read, and neither keeping nor deleting them gives you a
working fallback. Switch back by copying the real values out of your own Secret
first — set them inline as `oneuptimeSecret` / `encryptionSecret` /
`registerProbeKey`, or write them into `<release>-secrets` yourself.

Example:

```yaml
externalSecrets:
  oneuptimeSecret:
    existingSecret:
      name: one-uptime
      passwordKey: one-uptime-secret
  encryptionSecret:
    existingSecret:
      name: one-uptime
      passwordKey: encryption-secret
  registerProbeKey:
    existingSecret:
      name: one-uptime
      passwordKey: register-probe-key
```

### Rotating encryptionSecret

A new `encryptionSecret` alone cannot read what the old one encrypted. On an
install that holds data, run the pods with both keys, then the rotation Job,
as [Rotate ENCRYPTION_SECRET](https://oneuptime.com/docs/self-hosted/secrets#rotate-encryption_secret)
describes:

| Parameter | Description | Default |
|-----------|-------------|---------|
| `encryptionSecretRotation.previousSecret.existingSecret.name` | Name of a Secret you made holding the key `encryptionSecret` replaces. Every pod gets it as `ENCRYPTION_SECRET_PREVIOUS`: it reads what either key encrypted, and writes with the new one. | `nil` |
| `encryptionSecretRotation.previousSecret.existingSecret.passwordKey` | Key inside that Secret. | `encryption-secret` |
| `encryptionSecretRotation.previousSecret.file` | Path inside the pods to a file holding the key `encryptionSecret` replaces (for example, mounted from a Secrets Store CSI volume via `extraVolumes` and `extraVolumeMounts`). Every pod gets it as `ENCRYPTION_SECRET_PREVIOUS_FILE`. Set this or `existingSecret.name`, not both. | `nil` |
| `encryptionSecretRotation.runJob` | Run the `<release>-rotate-encryption-secret-<revision>` Job, which encrypts every stored value again with `encryptionSecret`. Set it on an upgrade after the one that rolled the pods with both keys; it needs `previousSecret` (`existingSecret.name` or `file`). | `false` |

### Keys read from a file

An inline key is used without the whitespace around it, so a key read from a
file (`helm --set-file encryptionSecret=key.txt`, Terraform's `file()`) works
without its final newline. That holds for `oneuptimeSecret`,
`encryptionSecret`, `registerProbeKey`, each probe's `key`, `globalRunner.key`
and `vllm.apiKey`, and for the copies the chart keeps in its own Secrets.

Older charts stored such a key in `<release>-secrets` with its newline. The
first upgrade that still sets the inline key stores it without. If you plan to
take an inline key out of your values, do it on a later upgrade: otherwise the
pods switch to the copy stored with the newline, which is a different key (for
`encryptionSecret`, one that cannot read your encrypted data).

The password of a database you run yourself (`externalPostgres.password`,
`externalValkey.password` and `externalClickhouse.password`) works from a file
too: it is stored without the line ending the file ends with (`\n`, or `\r\n`
from Windows), and otherwise exactly as written, so a password that begins or
ends with a space keeps it. Older charts stored it with that line ending, which
the database refused. The passwords of the built-in databases are stored as
written: their server and the pods read the same Secret.

### Secrets mounted as files

A pod can also read a secret from a file, such as one the Secrets Store CSI
Driver mounts from HashiCorp Vault, AWS Secrets Manager, Azure Key Vault or
Google Secret Manager. Set `NAME_FILE` to the file's path, and OneUptime reads
`NAME` from it, without the spaces and line breaks around it. That works for
`ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`,
`CLICKHOUSE_PASSWORD`, Valkey's passwords, the server's `GLOBAL_EMAIL_` and
`GLOBAL_TWILIO_AUTH_TOKEN` secrets, `VAPID_PRIVATE_KEY` and
`LETS_ENCRYPT_ACCOUNT_KEY`, as it did for `DATABASE_PASSWORD`.

Mount the files and set `NAME_FILE` with the top-level `extraVolumes`,
`extraVolumeMounts` and `extraEnv`, which reach every service that reads
these secrets:

```yaml
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

The chart still sets `ENCRYPTION_SECRET` from its Secret. The file wins, and
each pod's log names the file as it starts. Put the key the install runs with in
the file: a new key cannot read what OneUptime has encrypted. A file a pod
cannot read, or an empty one, stops the pod, and its log names the setting and
the file. The passwords of the built-in databases stay in the chart's Secrets,
which the databases read. See the
[Hardening Guide](https://oneuptime.com/docs/self-hosted/hardening#kubernetes).

With `ONEUPTIME_SECRET_FILE`, the chart's own pods that present the cluster key
read it from the same file: `helm test`, the doctor CronJob and the
CloudNativePG backup report. Of the top-level extras, each takes only that
entry of `extraEnv` and the `extraVolumeMounts` that hold its path, at the file
or a folder above it, with their `extraVolumes`; all of the mounts when the
path comes from `valueFrom`. The
doctor and the backup report run as service accounts of their own,
`<release>-doctor` and `<release>-postgresql-cnpg-backup-report`, and
`helm test` as the namespace's default one: a secret store that lets service
accounts in by name must let these in too, or their pods wait for the volume.

### Probe and Runner identity keys

`PROBE_KEY` and the bundled global Runner's key (`GLOBAL_RUNNER_KEY`) are not
shared application secrets — each one is the *identity* of a single probe or of
the global Runner. The server registers a brand-new probe the first time it sees
a key it does not recognise. They are configured per component rather than in
`externalSecrets`, and follow the same three-way precedence:

| Parameter                                    | Description                                                        | Default |
|----------------------------------------------|--------------------------------------------------------------------|---------|
| `probes.<key>.existingSecret.name`           | Name of an existing Secret holding this probe's `PROBE_KEY`.        | `nil`   |
| `probes.<key>.existingSecret.passwordKey`    | Key inside that Secret.                                             | `nil`   |
| `globalRunner.existingSecret.name`           | Name of an existing Secret holding the bundled global Runner's key (`GLOBAL_RUNNER_KEY`). | `nil`   |
| `globalRunner.existingSecret.passwordKey`    | Key inside that Secret.                                             | `nil`   |

An inline `probes.<key>.key` / `globalRunner.key` still wins, and is kept in
`<release>-secrets`, which the pods read it from; with neither set, the chart
generates the value into `<release>-secrets` as before. As with
`externalSecrets`, a key you serve yourself is not written into the
chart-managed Secret at all.

The global Runner's key is the one exception to the orphaning below: the server
keeps the global Runner under a fixed id and takes its key from the same value
the global Runner gets, so a regenerated key rotates it rather than leaving a
second one behind.

**Why this matters for Argo CD.** `helm template`, which Argo CD renders the
chart with, cannot read back the key the cluster keeps, so without
`gitops: argocd` a chart-generated key is a new random value on every render.
For an identity key that means a new probe is registered each time and the
previous one is orphaned. A monitor's probe list is fixed when the monitor is
created, so the monitor keeps pointing at a probe that no longer runs, and is
no longer checked from there. OneUptime never hands the old probe's monitors to
the new one by its name, which anyone with `REGISTER_PROBE_KEY` can send: the
server's log names the new probe, and in the Admin Dashboard, **Settings >
Global Probes > Move Monitors** on the old probe moves every monitor of it to
the new one in one step. New monitors are no longer given a global probe that
has been Disconnected for more than a day. Set `gitops: argocd` (see
[Argo CD and `helm template`](#argo-cd-and-helm-template)), or point these at
Secrets you own to pin the identities. Flux installs through Helm, which reads
the kept keys back, so it keeps them as `helm upgrade` does.

```yaml
probes:
  one:
    existingSecret:
      name: oneuptime-identities
      passwordKey: probe-one-key
globalRunner:
  existingSecret:
    name: oneuptime-identities
    passwordKey: global-runner-key
```

### Argo CD and `helm template`

`helm install` and `helm upgrade` read the keys and passwords the chart
generated back from the cluster, and keep them. So does Flux, which installs
through Helm. `helm template` cannot read the cluster, and Argo CD renders the
chart with it: a key the chart generates into the manifest is a new random one
on every render, and the next sync applies it. A new `encryptionSecret` cannot
read what the old one encrypted, and nobody can sign in with a password; the
database refuses a new PostgreSQL password, as it keeps the one it was set up
with; a new probe key registers a new probe and leaves your monitors on the old
one. With Argo CD, set:

```yaml
gitops: argocd
```

- **The keys and database passwords are made in the cluster.** The manifest
  holds none of them, so two renders of the same values are the same, byte for
  byte. A hook Job, `<release>-secrets-generate`, which Argo CD runs as a
  `PreSync` hook, creates each of the chart's Secrets that is missing
  (`<release>-secrets`, `<release>-postgresql`, `<release>-clickhouse`,
  `<release>-valkey`, and the operators' when they are on), writes a key only
  when it is missing or set in your values, and never changes one that exists.
  It leaves alone a key you serve from a Secret of your own (`externalSecrets`,
  `probes.<name>.existingSecret`, `globalRunner.existingSecret`, a database's
  `auth.existingSecret`). The pods read the same Secrets as before.
- **The migrate Job is an Argo CD `Sync` hook,** which Argo CD deletes and
  creates again on each sync, so a new version syncs without annotations of
  your own (see [Migration Job annotations](#migration-job-annotations)).
- **Disks grow, and the database-layout check runs, in the cluster.**
  `helm upgrade` reads the live StatefulSets: it keeps each data volume's
  template as it is, grows the claims when you raise a size, and refuses to
  move OneUptime to an operator's empty database while the data is in the
  built-in one. Under `helm template` it could do none of that: raising
  `clickhouse.persistence.size` or changing `global.storageClass` failed the
  sync with "updates to statefulset spec ... are forbidden". A second
  `PreSync` hook Job, `<release>-storage-sync`, now does it before the sync
  applies anything:
  - it fails the sync with the message `helm upgrade` gives when
    `postgresOperator.cnpg` or `clickhouseOperator.altinity` would be turned
    on or off while the data is on the other side, or when a database move
    would finish on an incomplete or abandoned copy or step back after cutover
    (`allowDatabaseLayoutChange` lets one sync through);
  - it grows each claim to the size you set, as
    [Growing a data volume](databases.md#growing-a-data-volume) describes.
    When a claim cannot grow, the sync stops before anything changes, and the
    Job's log says what to do;
  - when the data volume template of the built-in PostgreSQL, ClickHouse or
    Valkey StatefulSet, ClickHouse Keeper's or vLLM's changes (its size, its
    storage class, or Valkey's or vLLM's `persistence.enabled`), it deletes
    that StatefulSet with `--cascade=orphan`, and the sync creates it again
    with the new template. Its pods keep running and their claims keep their
    data; a claim that exists keeps its size and storage class, and the new
    template applies to claims made from then on. It deletes no pod and no
    claim, and no StatefulSet whose template stays the same.

The Jobs run the chart's `kubectl` image, the release's Runner image, which
carries a pinned kubectl (`image.overrides.kubectl` replaces it). The keys Job
runs as a ServiceAccount whose Role reads and patches only these Secrets, by
name. Kubernetes cannot limit creating to names, so it may
also create Secrets in their namespace. The storage Job's Role reads only the
release's database StatefulSets, their claims and the operators' databases,
by name, and deletes and patches only those StatefulSets and claims. Argo CD
and Helm delete each Job, its ServiceAccount and its Role once it succeeds.

**An application that already runs** keeps its keys when you set
`gitops: argocd`. The chart's Secrets then leave the manifest, and Argo CD
would prune them in that sync. The hook runs before, and marks each of them
`argocd.argoproj.io/sync-options: Prune=false,Delete=false` and
`argocd.argoproj.io/compare-options: IgnoreExtraneous`: Argo CD keeps them, also
when the application is deleted, and does not count them as out of sync.

`secrets.generateInCluster: true` makes the keys in the cluster without the
rest of `gitops: argocd`, for `helm install`, `helm upgrade` and other tools
that run Helm's `pre-install` and `pre-upgrade` hooks.

**What the chart warns about.** `helm install` and `helm upgrade` end with the
chart's warnings about your values (`NOTES.txt`): incoming email that is
refused, settings that no longer reach the cache, a second way in around your
ingress controller, autoscaling that cannot work, and more. Argo CD shows none
of them. The chart also renders them into the ConfigMap
`<release>-chart-findings`, the same on every render of the same values, so
Argo CD applies it like any other resource and never sees it drift. The app
mounts it: **Admin > OneUptime Health** lists each warning with its fix, and so
do `POST /api/admin/health/doctor` and
[`diagnose.sh`](troubleshooting.md). A sync that changes the warnings reaches
the running app pods without a restart.

## The admin account

A new server's first account becomes its admin, and only a sign-up link that
holds the server's setup token can create it: a sign-up without it is refused,
so nobody who reaches the server first can make themselves its admin. The chart
keeps the token in `<release>-secrets` (key `setup-token`) and keeps it across
upgrades, and `helm install` prints the command that prints the link. Once the
server has an account, the token is not used.

To have OneUptime create the account as it starts, with no browser, set
`firstAdmin`, with the password in a Secret of yours:

```console
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that
Secret. The pods start without it.

| Parameter                                          | Description                                                                                       | Default    |
|----------------------------------------------------|---------------------------------------------------------------------------------------------------|------------|
| `firstAdmin.email`                                 | The admin's email address. Needs `firstAdmin.existingSecret.name` too: the chart refuses one without it. | `""`       |
| `firstAdmin.name`                                  | The admin's name. `Admin` when empty.                                                             | `""`       |
| `firstAdmin.existingSecret.name`                   | The Secret that holds the admin's password, of 15 to 100 characters.                             | `""`       |
| `firstAdmin.existingSecret.passwordKey`            | The key of that Secret that holds the password.                                                   | `password` |
| `disableSignup`                                    | `true` turns the sign-up page off from a new server's first start: only people invited to a project can create an account. Read once, while the server is new; from then on **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides. The admin account is created either way. | `false`    |
| `externalSecrets.setupToken.existingSecret.name`   | A Secret of yours that holds the setup token. The chart then keeps none in `<release>-secrets`, and the notes read it from yours. | `nil`      |
| `externalSecrets.setupToken.existingSecret.passwordKey` | Key inside that Secret.                                                                      | `nil`      |

## Exposure and TLS

Two values say how people reach OneUptime and where TLS ends, and set up the
values that have to agree with them. [`configure.sh`](installation.md#or-have-configuresh-write-it)
asks both, after checking your cluster, and writes them:

```yaml
exposure: ingress
tls: external
```

| `exposure`     | People come in through                | The chart then |
|----------------|---------------------------------------|----------------|
| `loadBalancer` | the gateway's own `LoadBalancer` Service | gives the gateway's Service the type `LoadBalancer`, as the chart's default does. |
| `ingress`      | an ingress controller of yours        | renders the Ingress (`ingress.*`), as `ingress.enabled` does: a new install's gateway Service is internal, and `trustedProxyHops` follows `ingress.className` (see [Use your own ingress controller](#use-your-own-ingress-controller)). For a class the chart does not know, or none (the cluster's default class), it counts the one `X-Forwarded-For` entry most controllers add, the visitor's address, and sets `2`, where `ingress.enabled` alone stops and asks for `trustedProxyHops`. The install notes say so. |
| `gateway`      | a Gateway of yours (Gateway API)      | renders the routes (`gatewayApi.*`), as `gatewayApi.enabled` does: a new install's gateway Service is internal, and `trustedProxyHops` is `2`. `gatewayApi.parentRefs` names your Gateway (see [Use Gateway API](#use-gateway-api)). |
| `nodePort`     | a port on every node                  | gives the gateway's Service the type `NodePort`. |

| `tls`         | TLS ends | `httpProtocol` | `ssl.provision` |
|---------------|----------|----------------|-----------------|
| `letsEncrypt` | at the chart's gateway, with a certificate for `host` from Let's Encrypt. `host` is a domain name that points at the gateway, and ports 80 and 443 reach it. | `https` | `true` |
| `external`    | in front of OneUptime: at your ingress controller (`ingress.tls`, or cert-manager), Gateway, load balancer or CDN. | `https` | `false` |
| `none`        | nowhere: plain HTTP. | `http` | `false` |

Empty, the default, each leaves the chart as it was: the values it would set
decide.

What you set yourself wins over `exposure`: `nginx.service.type`,
`ingress.className`, `ingress.extraProxyHops`, `gatewayApi.extraProxyHops` and
`trustedProxyHops`. An upgrade keeps a `LoadBalancer` or `NodePort` gateway
Service behind an ingress controller or a Gateway, as it does with
`ingress.enabled` (see [Existing installs](#existing-installs)).

`httpProtocol` and `ssl.provision` say the same thing as `tls`, so the chart
refuses one set against it, and says which to change: `httpProtocol: https`
with `tls: none`, or `ssl.provision: true` with `tls: external` or `none`. It
also refuses a certificate from Let's Encrypt that nobody would reach:
`tls: letsEncrypt` behind an ingress controller or a Gateway, where the
gateway's Service is internal, with `nginx.enabled: false`, or for a `host`
that is `localhost` or an IP address. And it refuses `exposure: loadBalancer`
or `nodePort` with `nginx.enabled: false`, which runs no gateway.

To have the gateway serve a certificate of your own for `host`, leave `tls`
empty and see [Use your own certificate](#use-your-own-certificate).

## Networking & ingress

| Parameter                    | Description                                                          | Default        |
|------------------------------|----------------------------------------------------------------------|----------------|
| `nginx.ports.http`           | Port the gateway's Service serves OneUptime on. On a port other than 80, put it in `host` as well. See [Serve OneUptime on another port](installation.md#serve-oneuptime-on-another-port). | `80` |
| `nginx.ports.https`          | Port the gateway's Service serves HTTPS on: status pages on custom domains, and OneUptime itself with `ssl.provision` or your own certificate (`ssl.certificate.existingSecret`). | `443` |
| `nginx.ports.otlpGrpc`       | Port the gateway's Service takes OTLP over gRPC on, without TLS; the gateway listens on 4317 in its pod. `null` closes it. See [Send OTLP over gRPC](#send-otlp-over-grpc). | `4317` |
| `nginx.service.type`         | The gateway's Service type: `LoadBalancer`, `NodePort` or `ClusterIP`. Empty: the type `exposure` names (`loadBalancer`, `nodePort`), or `LoadBalancer`, or `ClusterIP` on a new install with `ingress.enabled` or `gatewayApi.enabled`; an upgrade keeps the type the Service has. See [Use your own ingress controller](#use-your-own-ingress-controller). | `""` |
| `nginx.service.loadBalancerIP` | Load balancer IP for the nginx service.                            | `nil`          |
| `nginx.service.externalTrafficPolicy` | `Local` keeps each visitor's own address on the way to the gateway. Empty keeps Kubernetes' default, `Cluster`. See [Visitor addresses](#visitor-addresses). | `""` |
| `nginx.listenAddress`        | The one address the gateway listens on inside its pod, such as `0.0.0.0:` (IPv4 only). Empty: every IPv4 and IPv6 address it has. | `""` |
| `nginx.listenOptions`        | Options of the gateway's listening socket, such as `backlog=4096`.  | `""`           |
| `nginx.http2`                | HTTP/2 for `host` on the gateway's HTTPS port, which it serves itself only with `ssl.provision: true` or your own certificate (`ssl.certificate.existingSecret`), and on `nginx.ports.otlpGrpc`. `false` turns it off there: OTLP over gRPC to the gateway stops, and OTLP over HTTP and browsers keep working over HTTP/1.1. For an nginx vulnerability in HTTP/2 that you cannot upgrade past yet; upgrading is the fix. See [Turn HTTP/2 off until you can upgrade](https://oneuptime.com/docs/self-hosted/hardening#turn-http2-off-until-you-can-upgrade). | `true` |
| `nginx.sslProtocols`         | TLS protocol versions accepted by the gateway on HTTPS ports (`TLSv1.2 TLSv1.3` or `TLSv1.3`). Deprecated protocols (TLS 1.0/1.1, SSLv3) are never enabled. | `"TLSv1.2 TLSv1.3"` |
| `nginx.sslEcdhCurve`         | OpenSSL TLS key-exchange group list (`ssl_ecdh_curve`) offered by the gateway. Prioritizes post-quantum hybrid ML-KEM groups (`X25519MLKEM768`, `SecP256r1MLKEM768`, `SecP384r1MLKEM1024`) ahead of classical ECDHE fallback. The gateway leaves out a group the OpenSSL its nginx links does not know, such as the ML-KEM groups before OpenSSL 3.5, and names it in its log; it offers `auto` when it knows none. | `"X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024:X25519:prime256v1:secp384r1:secp521r1"` |
| `nginx.statusPageProxyCache.enabled` | The status page micro-cache: the gateway keeps what the app answers about a status page that is open to everyone, answers the next visitors itself, and serves what it kept while the app restarts or fails. See [Status page micro-cache](#status-page-micro-cache). | `true` |
| `nginx.edgeRateLimit.enabled` | Rate limits the public status page and dashboard APIs at the gateway, per visitor address, and answers `429` past the limit. Turn it on only where the gateway sees each visitor's own address: see [Visitor addresses](#visitor-addresses). | `false` |
| `nginx.edgeRateLimit.requestsPerSecond` | Requests a second each visitor address may send, from 1 to 999999. | `60` |
| `nginx.edgeRateLimit.burst` | Requests each visitor address may send at once above that, from 0 to 999999. | `120` |
| `nginx.proxyProtocol.enabled` | The gateway takes only connections that open with the PROXY protocol on its Service's ports, and the visitor's address from it, for a load balancer that ends the connection itself. See [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol). | `false` |
| `nginx.proxyProtocol.trustedAddresses` | The addresses and CIDR ranges connections reach the gateway from, whose PROXY protocol the gateway takes the visitor's address from. Required with `nginx.proxyProtocol.enabled`. | `[]` |
| `nginx.trustedEdge.enabled` | The gateway answers `host` with `403` to every connection but those from your CDN's addresses and the cluster's private networks, for a `host` that a CDN such as Cloudflare proxies; status pages and dashboards on custom domains keep taking every connection. See [Accept host only through your CDN](#accept-host-only-through-your-cdn). | `false` |
| `nginx.trustedEdge.addresses` | The CDN's IP addresses and CIDR ranges. Cloudflare's published ranges as of the chart's release; set your CDN's instead. | Cloudflare's ranges |
| `nginx.trustedEdge.extraAddresses` | Addresses and CIDR ranges added to `nginx.trustedEdge.addresses`, such as a range your CDN published after the chart's release. | `[]` |
| `ingress.enabled`            | An Ingress to the gateway, for an ingress controller you already run. It also makes a new install's gateway Service internal and sets `trustedProxyHops` for `ingress.className`. `exposure: ingress` turns it on too. See [Use your own ingress controller](#use-your-own-ingress-controller). | `false` |
| `ingress.className`          | Your controller's IngressClass. With `nginx`, `traefik`, `alb`, `gce` or `gce-internal` the chart sets `trustedProxyHops` and the annotations the controller needs; any other class needs `trustedProxyHops`. Empty: the cluster's default class. | `""` |
| `ingress.annotations`        | Annotations of the Ingress. They win over the ones the chart adds for its class. | `{}` |
| `ingress.hosts`              | The Ingress's rules, each a `host` and `paths` (default `/`, `Prefix`). An entry without `host` matches every other name: status pages and dashboards on custom domains. Empty: one rule for `host` without its port, or for every name when `host` is an IP address. | `[]` |
| `ingress.tls`                | TLS for the Ingress (`secretName` and `hosts`), when your controller ends HTTPS. | `[]` |
| `ingress.serviceName`        | The Service the Ingress forwards to. Empty: the gateway, `<release>-nginx`, or the app, `<release>-app`, with `nginx.enabled: false`. A Service of yours needs `trustedProxyHops`. | `""` |
| `ingress.servicePort`        | That Service's port. Empty: `nginx.ports.http`, or `app.ports.http` with `nginx.enabled: false`. | `nil` |
| `ingress.extraProxyHops`     | Proxies in front of your controller that add to `X-Forwarded-For`, such as a CDN or WAF: added to the `trustedProxyHops` the chart sets. | `0` |
| `ingress.otlpGrpc.enabled`   | A second Ingress, `<release>-ingress-otlp-grpc`, for OTLP over gRPC through your controller, to the ingest tier or the app. See [Send OTLP over gRPC](#send-otlp-over-grpc). | `false` |
| `ingress.otlpGrpc.annotations` | Annotations of that Ingress. They win over the ones the chart adds for `nginx`; it does not take `ingress.annotations`. | `{}` |
| `gatewayApi.enabled`         | Gateway API routes to the gateway, for a Gateway you already run. It also makes a new install's gateway Service internal and sets `trustedProxyHops` to `2`. `exposure: gateway` turns them on too. See [Use Gateway API](#use-gateway-api). | `false` |
| `gatewayApi.parentRefs`      | The Gateway the routes attach to, as a route's `parentRefs`: its `name`, and its `namespace`, `sectionName` or `port` as needed. Required. | `[]` |
| `gatewayApi.hostnames`       | The names the HTTPRoute answers. Empty: `host` without its port, or every name when `host` is an IP address. | `[]` |
| `gatewayApi.annotations`     | Annotations of every route. | `{}` |
| `gatewayApi.timeouts`        | The HTTPRoute's `request` and `backendRequest` timeouts, such as `300s`. Empty: your Gateway's own, which is 15 seconds for Envoy Gateway. | `{}` |
| `gatewayApi.customDomains`   | A second HTTPRoute, without names, for status pages and dashboards on custom domains. | `false` |
| `gatewayApi.grpcRoute.enabled` | A GRPCRoute for OTLP over gRPC. It needs a name or a listener of its own. | `false` |
| `gatewayApi.grpcRoute.hostnames` | The GRPCRoute's own names, such as `otlp.example.com`. Empty: the HTTPRoute's, on a listener of its own. | `[]` |
| `gatewayApi.grpcRoute.parentRefs` | The GRPCRoute's own listener, named by its `sectionName`. Empty: `gatewayApi.parentRefs`. | `[]` |
| `gatewayApi.extraProxyHops`  | Proxies in front of your Gateway that add to `X-Forwarded-For`, such as a CDN, and `1` for GKE's Gateways: added to the `trustedProxyHops` the chart sets. | `0` |
| `metalLb.ipAddressPool.enabled` | A MetalLB address pool for the gateway's Service, on a cluster without a cloud load balancer: the chart creates the pool and an advertisement that announces it, and the Service takes its address from the pool. See [MetalLB](#metallb). | `false` |
| `metalLb.ipAddressPool.addresses` | The pool's addresses, which nothing else on your network may use: one address (`192.0.2.10/32`), a range (`192.0.2.10-192.0.2.20`) or a CIDR (`192.0.2.0/28`). Required with the pool on. | `nil` |
| `metalLb.ipAddressPool.namespace` | The namespace MetalLB runs in, where the pool and its advertisement go. | `metallb-system` |
| `metalLb.ipAddressPool.advertisement` | How MetalLB announces the pool: `l2`, `bgp` or `none`. See [MetalLB](#metallb). | `l2` |
| `metalLb.enabled`            | Deprecated: turns the pool on, as `metalLb.ipAddressPool.enabled` does. | `false` |
| `metalLb.ipAdddressPool`     | Deprecated, misspelt: its `enabled` turns the pool on, and its `addresses` count while `metalLb.ipAddressPool.addresses` is empty. | `nil` |
| `statusPage.cnameRecord`     | CNAME record for the status page. See [Custom domains](custom-domains.md). | `nil`    |

## Use your own ingress controller

To bring people in through an ingress controller you already run, turn on the
chart's Ingress and name the controller's class (for a Gateway of Gateway API,
see [Use Gateway API](#use-gateway-api)):

```yaml
ingress:
  enabled: true
  className: nginx
```

`exposure: ingress` does the same, and also sets `trustedProxyHops` for a class
the chart does not know: see [Exposure and TLS](#exposure-and-tls).

The chart then sets up the rest for that controller, unless your values say
otherwise:

- **The gateway's Service is internal.** On a new install `<release>-nginx` is
  a `ClusterIP` Service, so your controller is the only way in. An upgrade
  keeps the type the Service already has: see
  [Existing installs](#existing-installs).
- **`trustedProxyHops` follows the class.** Your controller adds each
  visitor's address to `X-Forwarded-For`, and the gateway then adds the
  controller's, so OneUptime reads the visitor's address that many entries in
  from the end:

  | `ingress.className` | Controller | `trustedProxyHops` |
  |---------------------|------------|--------------------|
  | `nginx` | ingress-nginx, or F5's NGINX Ingress Controller | `2` |
  | `traefik` | Traefik | `2` |
  | `alb` | AWS Load Balancer Controller | `2` |
  | `gce`, `gce-internal` | GKE Ingress. Google's load balancers add their own address too. | `3` |

  It is one less with `nginx.enabled: false`, where the Ingress forwards to
  the app itself. A CDN or WAF in front of your controller that adds to
  `X-Forwarded-For`, such as Cloudflare, adds one more: set
  `ingress.extraProxyHops: 1`. For any other class, or an `ingress.serviceName`
  of your own, set `trustedProxyHops` yourself: `helm install` stops and says
  so rather than guess. With `exposure: ingress`, the chart counts the one
  entry most controllers add instead, and `helm install` says so.
  `trustedProxyHops`, once set, always wins. See
  [Trusted proxies](#trusted-proxies).
- **Annotations for the class**, under your own in `ingress.annotations`,
  which win:
  - `nginx`: request bodies of up to 50 MB, and 300 seconds to read and send.
    ingress-nginx otherwise refuses bodies over 1 MB, which OpenTelemetry
    batches and attachments pass. F5's controller gets the same through its
    `nginx.org/` annotations.
  - `alb`: `alb.ingress.kubernetes.io/target-type: ip`, since an ALB reaches
    an internal Service only at its pods.
  - `gce` and `gce-internal`: the class in the `kubernetes.io/ingress.class`
    annotation, which GKE reads instead of `spec.ingressClassName`. The
    gateway's Service gets `cloud.google.com/neg: '{"ingress": true}'`, which
    GKE needs to reach an internal Service.

`helm install` and `helm upgrade` say which hop count is in effect.

**Your controller must see visitors' addresses.** OneUptime trusts the address
your controller writes, so the controller's own Service has to keep it: for
ingress-nginx behind a load balancer that passes the visitor's address through,
`externalTrafficPolicy: Local` on the controller's Service (see
[Visitor addresses](#visitor-addresses)), or the PROXY protocol where the load
balancer sends it.

**One id for each request.** ingress-nginx gives each request an id (32 hex
digits, unless the request came with an `X-Request-ID` of its own), writes it
at the end of its access line and sends it on in `X-Request-ID`. The gateway,
`<release>-nginx`, keeps it and writes it at the end of its own access line as
`req=`, and the app, `<release>-app`, answers with it in `X-Request-Id` and
writes its first 8 hex digits on each line of the request as
`[ref 1a2b3c4d]`: the reference an error message shows. One search of the
`kubectl logs` of all three for the reference finds the request. With a
controller that sends no id, the gateway makes one. The gateway replaces an id
that does not start with 8 hex digits, is longer than 128 characters or holds
anything but letters, digits, dots, dashes, underscores and colons, so the
controller's line then names another id.

**What else each controller needs:**

- **Traefik** has no limit on request bodies. Traefik 3 gives a request 60
  seconds to arrive (its entry point's `respondingTimeouts.readTimeout`): for
  large uploads on slow links, raise it in Traefik's own configuration.
- **An AWS ALB** is internal unless the Ingress says
  `alb.ingress.kubernetes.io/scheme: internet-facing`, and it closes a
  connection idle for 60 seconds. For longer requests, add
  `alb.ingress.kubernetes.io/load-balancer-attributes: idle_timeout.timeout_seconds=300`.
- **GKE**'s load balancer waits 30 seconds for an answer, and asks `/` whether
  the gateway is healthy. Give the gateway's Service a BackendConfig with a
  300-second timeout and a health check on `/status`:

  ```yaml
  apiVersion: cloud.google.com/v1
  kind: BackendConfig
  metadata:
    name: oneuptime-backend
  spec:
    timeoutSec: 300
    healthCheck:
      type: HTTP
      requestPath: /status
  ```

  and name it in `nginx.service.annotations`:
  `cloud.google.com/backend-config: '{"default": "oneuptime-backend"}'`.

**Status pages and dashboards on custom domains.** The Ingress has one rule,
for `host`, unless `ingress.hosts` says otherwise. To route the custom domains
through your controller too, add an entry without `host`, which matches every
other name:

```yaml
ingress:
  hosts:
    - host: oneuptime.example.com
    - paths:
        - path: /
          pathType: Prefix
```

Their HTTPS then ends at your controller, which needs a certificate for each
name, from cert-manager for example: the certificates OneUptime orders for
custom domains are served on the gateway's own HTTPS port, which the Ingress
does not use.

### Existing installs

Changing a `LoadBalancer` Service's type releases its external address, and
whatever still uses that address stops working. So an upgrade that turns on
`ingress.enabled` (or `gatewayApi.enabled`, below) keeps the gateway's
`LoadBalancer` or `NodePort` Service, and
`helm upgrade` prints ACTION REQUIRED: the Service is a second way in, around
your controller's TLS and any firewall in front of it. While it is,
`trustedProxyHops` stays at `1`: with the count your controller needs, whoever
comes in through the gateway's own Service would choose the address OneUptime
sees. To switch:

1. Point everything that uses the gateway's address at your controller: DNS
   records, the CNAME records of custom domains, probes and OpenTelemetry
   exporters.
2. Set `nginx.service.type: ClusterIP` (and remove `nginx.service.externalIPs`,
   if you set any), and run `helm upgrade`. The chart then sets
   `trustedProxyHops` for your class.

`helm template`, and tools that deploy with it such as Argo CD, cannot see the
live Service, so they render as a new install does: there, set
`nginx.service.type: LoadBalancer` to keep the gateway's address.

## Send OTLP over gRPC

The gateway takes OTLP over gRPC without TLS on port 4317 of its Service
(`nginx.ports.otlpGrpc`, the OpenTelemetry default). Where people reach the
gateway's own Service (a `LoadBalancer`, the default without `ingress.enabled`),
point an exporter at `oneuptime.example.com:4317` with TLS off, and send your
ingestion key in the `x-oneuptime-token` header:

```yaml
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read
the key and the telemetry. With `ssl.provision: true`, exporters can send over
TLS to `host` on `nginx.ports.https` instead.

**Through your ingress controller.** `ingress.otlpGrpc.enabled` adds a second
Ingress, `<release>-ingress-otlp-grpc`, for the OTLP gRPC services alone, on
the names and with the `tls` of the chart's Ingress. It sends them to the ingest
tier when it runs, or to the app, as HTTP/2 without TLS. With
`className: nginx` it carries `nginx.ingress.kubernetes.io/backend-protocol:
GRPC` for ingress-nginx and `nginx.org/grpc-services` for F5's controller,
with the gateway's own limits for gRPC: 4 MB requests, 120 seconds to read and
send. Exporters then send to `oneuptime.example.com:443` over TLS, which
ingress-nginx needs for HTTP/2:

```yaml
ingress:
  enabled: true
  className: nginx
  tls:
    - secretName: oneuptime-tls
      hosts:
        - oneuptime.example.com
  otlpGrpc:
    enabled: true
```

For another controller, put what it needs to pass gRPC on to a backend without
TLS in `ingress.otlpGrpc.annotations`. For a Gateway of Gateway API, see
`gatewayApi.grpcRoute` in [Use Gateway API](#use-gateway-api).

**Close the port.** `nginx.ports.otlpGrpc: null` takes port 4317 off the
gateway and its Service; OTLP over HTTP keeps working on `nginx.ports.http`.
`nginx.http2: false` turns gRPC off on the port too.

## Use Gateway API

To bring people in through a Gateway you already run (Envoy Gateway, Istio,
Cilium, NGINX Gateway Fabric, Traefik, GKE), turn on the chart's Gateway API
routes and name the Gateway:

```yaml
gatewayApi:
  enabled: true
  parentRefs:
    - name: eg
      namespace: envoy-gateway-system
```

`exposure: gateway`, with `gatewayApi.parentRefs`, does the same: see
[Exposure and TLS](#exposure-and-tls).

The chart renders an HTTPRoute, `<release>-http`, for `host` without its port
(or the names in `gatewayApi.hostnames`), to the gateway's Service on
`nginx.ports.http`. Your cluster needs Gateway API's CRDs, which your Gateway's
implementation installs: v1.1 or later for the GRPCRoute below. A Gateway in
another namespace takes routes from its own namespace alone unless its
listener's `allowedRoutes` lets OneUptime's attach:

```yaml
allowedRoutes:
  namespaces:
    from: All # or Selector, with a selector for OneUptime's namespace
```

As with an Ingress, the chart sets up the rest unless your values say
otherwise:

- **The gateway's Service is internal** on a new install. An upgrade keeps a
  `LoadBalancer` or `NodePort` Service: see [Existing installs](#existing-installs).
- **`trustedProxyHops` is `2`.** Your Gateway adds each visitor's address to
  `X-Forwarded-For`, as Envoy Gateway, Istio, Cilium, NGINX Gateway Fabric and
  Traefik do, and the gateway then adds the Gateway's. GKE's Gateways add their
  load balancer's address too: set `gatewayApi.extraProxyHops: 1`, and 1 more
  for each CDN or proxy in front. With an Ingress as well, the two must need
  the same count, or `helm install` asks you to set `trustedProxyHops`.

`helm install` and `helm upgrade` say which hop count is in effect, and
`diagnose.sh` says whether your Gateway accepted each route.

**Timeouts.** Envoy Gateway ends a request after 15 seconds unless the route
says otherwise, and some of OneUptime's take longer: the gateway itself waits up
to 300 seconds for AI answers. Give the route as long:

```yaml
gatewayApi:
  timeouts:
    request: 300s
```

The chart sets no timeout by itself, since some Gateways refuse a route that
sets one.

**OTLP over gRPC.** OpenTelemetry exporters that send OTLP over gRPC come in by
a GRPCRoute, `<release>-otlp-grpc`, to the ingest tier when it runs, or to the
app, the Services that serve it, around the gateway. A Gateway may refuse one
of an HTTPRoute and a GRPCRoute that share a name on a listener, keeping the
older, and that can be the HTTPRoute people reach OneUptime through. So the
GRPCRoute needs a listener of its own. Add one to your Gateway, such as this one
on OTLP's port 4317, with the certificate for `host`:

```yaml
- name: otlp-grpc
  protocol: HTTPS
  port: 4317
  hostname: oneuptime.example.com
  tls:
    certificateRefs:
      - name: oneuptime-tls
  allowedRoutes:
    namespaces:
      from: All
```

and name the listener of each route in your values (exporters then send to
`https://oneuptime.example.com:4317`):

```yaml
gatewayApi:
  parentRefs:
    - name: eg
      namespace: envoy-gateway-system
      sectionName: https
  grpcRoute:
    enabled: true
    parentRefs:
      - name: eg
        namespace: envoy-gateway-system
        sectionName: otlp-grpc
```

Or give it a name of its own in `gatewayApi.grpcRoute.hostnames`, such as
`otlp.example.com` (exporters then send to `https://otlp.example.com`). Your
Gateway then needs a listener that takes that name, with a certificate that
does not hold `host` as well: Envoy Gateway turns HTTP/2 off, which gRPC needs,
for listeners of one port whose certificates share a name.

`helm install` stops, and says why, on a GRPCRoute that could share a name and
a listener with one of the HTTPRoutes.

**Status pages and dashboards on custom domains.**
`gatewayApi.customDomains: true` adds a second HTTPRoute,
`<release>-custom-domains`, without names: it takes every name no other route
on the listener has. Your Gateway then needs a
listener that takes those names (one without a `hostname`), and for HTTPS a
certificate for each, from cert-manager for example: the certificates
OneUptime orders for custom domains are served on the gateway's own HTTPS
port, which the routes do not use. With it on, the GRPCRoute needs a listener
of its own.

### Gateways

- **Envoy Gateway** and **Istio** (in its Gateway API mode) serve a Gateway like
  this one, with `gatewayClassName: eg` (Envoy Gateway's quick start) or
  `istio`, and a Secret holding the certificate for `host`:

  ```yaml
  apiVersion: gateway.networking.k8s.io/v1
  kind: Gateway
  metadata:
    name: eg
    namespace: envoy-gateway-system
  spec:
    gatewayClassName: eg
    listeners:
      - name: https
        protocol: HTTPS
        port: 443
        hostname: oneuptime.example.com
        tls:
          certificateRefs:
            - name: oneuptime-tls
        allowedRoutes:
          namespaces:
            from: All
  ```

  Each adds the visitor's address to `X-Forwarded-For` as it comes, so
  `trustedProxyHops` is `2` with nothing more to set, provided the Gateway's
  own Service keeps visitors' addresses: see
  [Visitor addresses](#visitor-addresses).
- **GKE**'s Gateways add their load balancer's address too
  (`gatewayApi.extraProxyHops: 1`). Their load balancer waits 30 seconds for an
  answer and asks `/` whether the gateway is healthy: give the gateway's
  Service a `GCPBackendPolicy` with `timeoutSec: 300` and a `HealthCheckPolicy`
  with `requestPath: /status`.
- **OpenShift**'s router serves an Ingress (`ingress.enabled` with
  `ingress.className: openshift-default`), or a Route of your own to
  `<release>-nginx`:

  ```bash
  oc create route edge --service=<release>-nginx --hostname=oneuptime.example.com
  ```

  It adds the visitor's address to `X-Forwarded-For`, as its default
  `forwardedHeaderPolicy`, `Append`, says, so set `trustedProxyHops: 2`, and
  `nginx.service.type: ClusterIP` with a Route of your own.

## MetalLB

The gateway's Service is a `LoadBalancer` Service, which a cloud gives an
address. On bare metal, or any cluster without a load balancer of its own,
nothing does, and `kubectl get service my-oneuptime-nginx` shows
`EXTERNAL-IP <pending>` for good. [MetalLB](https://metallb.io) gives such
Services addresses from pools of addresses you own. Install it (0.13 or
later, see [its installation guide](https://metallb.io/installation/)), and
give the chart addresses on your network that nothing else uses:

```yaml
metalLb:
  ipAddressPool:
    enabled: true
    addresses:
      - 192.0.2.10/32
```

In `metalLb.ipAddressPool.namespace`, `metallb-system` by default, the chart
then creates:

- `my-oneuptime-metallb-address-pool`, an `IPAddressPool` of those
  addresses;
- `my-oneuptime-metallb-advertisement`, which announces that pool and no
  other. MetalLB gives out a pool's addresses but answers on them only once
  an advertisement covers the pool: without one, the Service gets an address
  that nothing answers on.

The gateway's Service then asks MetalLB for its address from the pool, with
the annotation `metallb.io/address-pool` and its older name,
`metallb.universe.tf/address-pool`. `kubectl get service my-oneuptime-nginx`
shows the address as its `EXTERNAL-IP`: point `host`'s DNS record at it.
Whoever runs `helm install` needs the rights to create the pool and its
advertisement in MetalLB's namespace.

**The addresses** may be one address (`192.0.2.10/32`), a range
(`192.0.2.10-192.0.2.20`) or a CIDR (`192.0.2.0/28`). No machine, router or
DHCP server may use them, your nodes included: with `l2`, a node MetalLB
picks answers for each address it gives out, whoever else has it. With
`l2`, they must also be on the network your nodes are on.

**How MetalLB announces them**, `metalLb.ipAddressPool.advertisement`:

- `l2`, the default: an `L2Advertisement`. One node answers for the address
  on its network (ARP, or NDP for IPv6), and another takes over when it
  fails, so every visitor comes in through that node.
- `bgp`: a `BGPAdvertisement`, which tells your routers about the address
  through the BGP peers (`BGPPeer`) you set up in MetalLB.
- `none`: no advertisement, for when one of yours covers the pool (an
  advertisement without `ipAddressPools` or `ipAddressPoolSelectors` covers
  every pool). Beside one of yours of the same kind, the chart's changes
  nothing, so you can keep `l2` or `bgp` too.

**Visitor addresses.** MetalLB passes each visitor's address through. Set
`nginx.service.externalTrafficPolicy: Local` to keep it on the way to the
gateway (see [Visitor addresses](#visitor-addresses)); with `l2`, MetalLB then
answers from a node that runs a gateway pod.

**A pool of your own.** To have the gateway's Service take its address from
a pool you made yourself, leave `metalLb.ipAddressPool` off and name your
pool in the Service's annotations:

```yaml
nginx:
  service:
    annotations:
      metallb.io/address-pool: my-pool
```

**`metalLb.enabled`** is deprecated. It used to have the Service ask for the
chart's pool without creating it, unless `metalLb.ipAddressPool.enabled` was
on too, and the Service then waited for an address for good. It now turns
the pool on, as `metalLb.ipAddressPool.enabled` does. `helm install` and
`helm upgrade` stop when the pool has no addresses, and say to set
`metalLb.ipAddressPool.addresses`.

If the Service still shows `EXTERNAL-IP <pending>`,
`kubectl describe service my-oneuptime-nginx` shows MetalLB's reason in its
events, and the chart's `diagnose.sh` says what to check.

## Status page micro-cache

A status page draws its biggest crowd while something is down, when the app
is busiest. The gateway answers the crowd itself: what the app answers about
a page that is open to everyone - its overview, summary, settings, badge and
the lists of its tabs - carries a public `Cache-Control`, and the gateway
keeps it for the time that allows: 15 seconds for most answers, a minute for
a badge. Each custom domain, each URL and each time zone a visitor asks for
is kept apart. When the app restarts or fails, the gateway keeps serving
what it kept, so the page stays up; an answer nobody reads for five minutes
is dropped. The cache has a disk of its own, a 512Mi `emptyDir` apart from the
request bodies the gateway writes, and nginx keeps it under 256 MB.

Nothing of a page that is not open to everyone is kept: a private page, one
behind a password or single sign-on, and one with an IP allowlist are
answered `no-store`. A request with an `Authorization` header is never
answered from the cache, nor kept. A page made private stops being served
from the cache within 30 seconds. The one exception is a page's embedded
status badge, which anyone with its link may see, whatever the page: the
gateway keeps it for whoever asks with that link, so a badge turned off, or
whose token was regenerated, still shows at its old link for up to 3 minutes.

`X-Cache-Status` says where each answer came from: `HIT`, `STALE` and
`UPDATING` from the cache; `MISS`, `EXPIRED` and `BYPASS` from the app.
`nginx.statusPageProxyCache.enabled: false` turns the cache off.

The gateway also keeps the pages' own files whose names change with their
content - the scripts and stylesheets of each build, the Tailwind runtime
and the fonts - which the app lets anyone keep for a year. A crowd's first
visits load them from the gateway, also while the app restarts. They have a
1Gi `emptyDir` of their own (`static-asset-cache`), and nginx keeps them under
512 MB; a file nobody reads for a week is dropped.

## Images

| Parameter             | Description                                                                              | Default              |
|-----------------------|------------------------------------------------------------------------------------------|----------------------|
| `global.imageRegistry` | One registry for every image the chart runs, such as the registry an air-gapped install mirrors into (`registry.example.com`, or with a path). OneUptime's images (the Runner's among them, which the chart's kubectl Jobs also run) come from `<imageRegistry>/<image.repository>/<name>` in place of `image.registry`, and the bundled PostgreSQL, ClickHouse, Valkey, PgBouncer and vLLM images from `<imageRegistry>/<their repository>`, so mirror them under the same names and tags. A repository that already names a registry, `image.overrides` and `global.azure.images` are used as written; the KEDA, CloudNativePG and Altinity operator subcharts take their registry from their own values. | `""` |
| `image.registry`      | Docker image registry for OneUptime's own images, when `global.imageRegistry` is empty.   | `docker.io`          |
| `image.repository`    | Docker image repository.                                                                 | `oneuptime`          |
| `image.tag`           | Docker image tag. Pin this in production (see [Production checklist](production-checklist.md)). | `release`     |
| `image.pullPolicy`    | Image pull policy.                                                                        | `Always`             |
| `image.type`          | `community-edition` (the Apache-2.0 images, SAML and OIDC single sign-on included) or `enterprise-edition` (the Enterprise Edition images: the same tags with an `enterprise-` prefix, adding the enterprise features (SCIM, audit logs, team compliance, instance health dashboards) under the OneUptime Enterprise License). Production use of the Enterprise Edition requires a subscription under that license; an install with no license, or one holding a license whose expiry was never recorded, runs as a 14-day trial, which is for evaluation. After the trial (or 30 days after a license expires), SCIM and audit logging stop and enterprise configuration becomes read-only until a license is activated; single sign-on does not depend on the license, and core monitoring is never affected. | `community-edition`  |
| `image.restartPolicy` | Image restart policy.                                                                     | `Always`             |
| `imagePullSecrets`    | Pull secrets (a list of `name:` entries) for every pod the chart defines, the bundled PostgreSQL, ClickHouse and Valkey and the operator-run databases included. Set it for a registry that asks for credentials, such as an air-gapped install's mirror. | `nil` |

## Autoscaling & availability

| Parameter                                       | Description                                                                                   | Default |
|-------------------------------------------------|-----------------------------------------------------------------------------------------------|---------|
| `deployment.replicaCount`                       | Number of replicas.                                                                            | `1`     |
| `keda.enabled`                                  | Render the chart's KEDA `ScaledObject`s, so the opted-in tiers scale on queue backlog instead of a plain HorizontalPodAutoscaler. Opt a tier in with `<service>.keda.enabled`. | `false` |
| `keda.install`                                  | Install the bundled KEDA operator. Unset by default, which makes it follow `keda.enabled`; set it to `false` to use a KEDA your platform team already runs. See [KEDA Ops](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/Keda.md). | unset |
| `autoscaling.enabled`                           | Enable autoscaling. Each HorizontalPodAutoscaler measures CPU and memory utilization (the gateway's: CPU alone) against its pods' requests, which each OneUptime service has by default (see [Resources](#resources)). When you set a service's `resources`, include the requests it scales on: after install and upgrade, the chart warns about any that are missing. | `false` |
| `autoscaling.minReplicas`                       | Minimum number of replicas.                                                                    | `1`     |
| `autoscaling.maxReplicas`                       | Maximum number of replicas.                                                                    | `100`   |
| `autoscaling.targetCPUUtilizationPercentage`    | Target CPU utilization, as a percentage of what the pods request. May be over 100.             | `80`    |
| `autoscaling.targetMemoryUtilizationPercentage` | Target memory utilization, as a percentage of what the pods request. May be over 100; `0` scales on CPU alone. Not for the gateway: see [Scaling the gateway on memory](#scaling-the-gateway-on-memory). | `80`    |
| `<service>.autoscaling`                         | Per-service override of the global block. Omitted keys inherit the global value. `<service>` = app/worker/criticalWorker/nginx/home/ingest/probes.&lt;key&gt;. | `{}` (inherit) |
| `podDisruptionBudget.enabled`                   | Create a PodDisruptionBudget for each stateless deployment (app, worker, nginx, home, probes, pgbouncer) to cap voluntary disruptions during node drains / upgrades. | `false` |
| `podDisruptionBudget.minAvailable`              | Minimum pods that must stay available. Integer or percentage (e.g. `"50%"`). Takes precedence over `maxUnavailable`. Leave empty to use `maxUnavailable`. | `""` |
| `podDisruptionBudget.maxUnavailable`            | Maximum pods that may be unavailable during a voluntary disruption. Integer or percentage.    | `1`     |
| `<service>.podDisruptionBudget`                 | Per-service override of the global block. Omitted keys inherit the global value. `<service>` = app/worker/nginx/home/probes.&lt;key&gt;/pgbouncer. | `{}` (inherit) |
| `deployment.spreadReplicasAcrossNodes`          | Give each stateless service a soft rule that puts its replicas on different nodes, so one node drain or node failure cannot take every replica down. Never blocks scheduling. Any `topologySpreadConstraints` you set replace it. See [Spreading replicas across nodes](#spreading-replicas-across-nodes). | `true` |
| `deployment.terminationGracePeriodSeconds`      | Seconds Kubernetes gives a stateless pod to stop. Each pod that runs OneUptime's code is told this time, less its preStop sleep and 5 seconds, in `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`: its queue workers use it to finish their jobs, and it stops before Kubernetes kills it. If it gives up on a job, its last log line, `GracefulShutdown: shutdown in ...`, names the job. Set it per service with `<service>.terminationGracePeriodSeconds`; the worker, critical worker, telemetry writer, probes and global runner use `90`. An `extraEnv` entry named `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS` wins. | `60` |
| `deployment.preStopSleepSeconds`                | Seconds a pod waits before it stops, so load balancers stop sending it requests first. Set it per service with `<service>.preStopSleepSeconds`; `0` turns the wait off. The worker, the critical worker and the probes do not wait. | `10` |

### Scaling the gateway on memory

The gateway (`nginx`) scales on CPU alone. nginx starts a worker per core of
its node, about 7 MiB each, so what a pod holds depends on its node more than
on its visitors: 128 MiB at rest on 16 cores, which is all it requests, and
243 MiB on 32 cores. More pods do not change that.

To scale it at an amount of memory too, set the percentage of the request that
this is: a target may be over 100. The gateway requests 128Mi, so 256Mi is 200:

```yaml
nginx:
  autoscaling:
    targetCPUUtilizationPercentage: 85
    targetMemoryUtilizationPercentage: 200
```

Choose an amount well above what the gateway holds at rest on your largest
node. A `scale` profile from `medium` up requests more for it, and the
percentage is then of that.

## Resources

Without a `scale` profile, each service whose `resources` you leave empty
requests the CPU and memory below, and each but PostgreSQL and ClickHouse
gets a memory limit. So every pod is Burstable: the scheduler reserves room
for it, the kubelet does not evict it first when a node runs short of memory,
and the cluster autoscaler adds a node when one is full. Nothing gets a CPU
limit, which would throttle a service just when it is busiest. A
`scale` profile sets its own resources instead, but for ClamAV's and the test
server's, which no profile sizes: they keep these.

| Service | Values key | Requests: CPU, memory | Memory limit |
|---|---|---|---|
| App | `app.resources` | 500m, 1Gi | 4Gi |
| Ingress gateway (nginx) | `nginx.resources` | 100m, 128Mi | 2Gi |
| Each probe | `probes.<key>.resources` | 100m, 256Mi | 4Gi |
| Each probe's browser runner | `probes.<key>.browserRunner.resources` | 100m, 256Mi | 4Gi |
| Global Runner | `globalRunner.resources` | 100m, 256Mi | 1Gi |
| Migration Job | `migrate.resources` | 250m, 512Mi | 2Gi |
| Worker, when turned on | `worker.resources` | 250m, 512Mi | 3Gi |
| Critical worker, when it runs | `criticalWorker.resources` | 250m, 512Mi | 3Gi |
| Telemetry writer, when turned on | `telemetryWriter.resources` | 250m, 512Mi | 3Gi |
| Ingest, when turned on | `ingest.resources` | 250m, 512Mi | 3Gi |
| PgBouncer, when turned on | `pgbouncer.resources` | 100m, 128Mi | 512Mi |
| ClamAV, when turned on | `clamav.resources` | 100m, 1536Mi | 4Gi |
| Test server, when turned on | `testServer.resources` | 50m, 128Mi | 1Gi |
| PostgreSQL | `postgresql.primary.resources` | 250m, 512Mi | none |
| ClickHouse | `clickhouse.resources` | 500m, 1Gi | none |
| Valkey | `valkey.master.resources` | 250m, 512Mi | 4Gi |

OneUptime's services run Rust, which has no heap to size: a service's
memory limit caps what it uses. The test server runs Node.js, which sizes its
heap to three quarters of the memory limit
([Example: the Node.js heap](#example-the-nodejs-heap)). The app's 4Gi is
about five times what the Node.js app it replaced was measured to use with
100 monitors. A probe's synthetic monitors run in its browser runner, a
container beside the probe whose 4Gi holds two checks at once. nginx starts a
worker per core of its node, 243 MiB in all at rest on 32 cores, so its 2Gi
holds a node of about 240 cores.

ClamAV keeps its signatures in memory: 952 MiB measured with
`clamav/clamav:1.4`. After each update it loads the new ones while the old
ones still scan, which took 1.9 GiB for 13 seconds, so its 4Gi holds a reload
of signatures twice today's size.

PostgreSQL and ClickHouse get no memory limit, so an upgrade never stops a
database that uses more than a new limit would allow. ClickHouse then caps
itself at 80% of its node's memory, and PostgreSQL keeps `shared_buffers` at
256MB. Set their `limits.memory` to bound them: ClickHouse then caps itself at
80% of it, and PostgreSQL derives `shared_buffers` and `effective_cache_size`
from it.

Anything you set in a service's `resources` replaces all of its defaults: a
request alone leaves the pod with no memory limit. So set the requests and the
limit together:

```yaml
app:
  resources:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      memory: 6Gi
```

`requests: {}` renders no resources at all, as the chart did before. The
migration Job's init container that waits for PostgreSQL takes
`migrate.waitForPostgres.resources` (50m and 64Mi requested, a 128Mi limit),
as does the one the app, worker, critical worker, telemetry writer, ingest and
nginx pods get when they run an image older than 18.5.0, and ClickHouse's
config init container `clickhouse.configInit.resources` (the same, with no CPU
limit). After install and upgrade, the chart warns about
each Node.js service whose `resources` you set without a memory limit.

To see what each container gets before you upgrade:

```console
helm template my-oneuptime oneuptime/oneuptime -f values.yaml | grep -B2 -A6 "resources:"
```

## Probes

Configured per probe under `probes.<key>`.

| Parameter                                         | Description                                                            | Default |
|---------------------------------------------------|------------------------------------------------------------------------|---------|
| `probes.<key>.name`                               | Probe name.                                                            | `<key>` |
| `probes.<key>.description`                         | Probe description.                                                     | `nil`   |
| `probes.<key>.key`                                | Probe key. Set to a long random string to secure your probes.         | `nil`   |
| `probes.<key>.existingSecret.name`                | Read this probe's `PROBE_KEY` from a Secret you manage instead. See [Probe and Runner identity keys](#probe-and-runner-identity-keys). | `nil`   |
| `probes.<key>.existingSecret.passwordKey`         | Key inside that Secret.                                               | `nil`   |
| `probes.<key>.oneuptimeUrl`                       | The address the probe reaches OneUptime at. Empty: this release's app, by its name in the cluster. For a probe in a release of its own, see [A probe in a namespace of its own](#a-probe-in-a-namespace-of-its-own). | `""`    |
| `probes.<key>.monitoringWorkers`                  | Number of parallel processes used to monitor resources.               | `3`     |
| `probes.<key>.monitorFetchLimit`                  | Monitors each worker asks for at a time: the probe checks up to `monitoringWorkers` × this many at once. For tens of thousands of monitors, 50: see [Running many monitors](production-checklist.md#running-many-monitors). | `10`    |
| `probes.<key>.automountServiceAccountToken`       | Mount a Kubernetes service-account token into Probe pods. Disabled by default because Probes do not require Kubernetes API credentials. | `false` |
| `probes.<key>.allowPrivateNetworkMonitors`        | Let API, Website, External Status Page, Custom JavaScript Code and Synthetic monitors on this probe reach private network addresses (RFC-1918, CGNAT, IPv6 unique-local). Chart probes register as global probes, so this opens those targets to monitors from **every project** on the instance. Loopback, link-local and cloud metadata addresses stay blocked either way. Ignored, with a startup warning, when `billing.enabled` is `true`; deploy a private probe there instead. | `false` |
| `probes.<key>.holdResultsWhenOffline`             | Whether this probe holds the results of failed checks of public addresses while it has lost the internet access it had (`PROBE_HOLD_RESULTS_WHEN_OFFLINE`). Unset leaves the probe's own default (`true`); set to `false` to report every failed check as it is. Checks of private addresses and Test Monitor runs are reported either way, and an air-gapped probe that never reached the internet reports every check. | `nil` (probe default `true`) |
| `probes.<key>.internetAccessCheckEnabled`         | Whether this probe checks that it reaches the internet (`PROBE_INTERNET_ACCESS_CHECK_ENABLED`): as it starts, every ten minutes and after a failed check of a public address, it asks `google.com` and four other well-known sites. Unset leaves the probe's own default (`true`); set to `false` on a network that is kept off the internet: the probe then asks none of them, and reports every failed check as it is, whatever `holdResultsWhenOffline` says. | `nil` (probe default `true`) |
| `probes.<key>.certificateRevocationCheckEnabled`  | Whether this probe asks a certificate's issuer whether it has revoked the certificate (`PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED`), when a monitor checks an `https` address. Unset leaves the probe's own default (`true`); set to `false` where the probe reaches no issuer, as in a cluster that is kept off the internet: each one it cannot reach costs a check a few seconds. Leave it on for an authority of your own inside that network, which does answer. | `nil` (probe default `true`) |
| `probes.<key>.sendRecentLogs`                     | Whether this probe sends its recent warnings, errors, connection failures and startup settings with its check-ins (`PROBE_SEND_RECENT_LOGS`), for OneUptime Health > Global Probes to show. Unset leaves the probe's own default (`true`); set to `false` to keep them in the probe's own log. | `nil` (probe default `true`) |
| `probes.<key>.syntheticMonitorScriptTimeoutInMs`  | Timeout for synthetic monitor scripts in milliseconds (`1`–`2147363647`). The upper bound reserves 120 seconds for browser and worker startup within Node.js's safe timer range. | `60000` |
| `probes.<key>.syntheticMonitorMaxConcurrency`     | Maximum isolated synthetic browser processes per Probe; extra executions queue FIFO. Unset, the browser runner runs as many at once as fit its own memory limit (`browserRunner.resources`) after 384 MiB for itself, at up to `syntheticMonitorMaxProcessTreeRssBytes` each, up to 4: one at a time in 2Gi (the `small` profile's), two in 4Gi (`medium`'s, and with no profile and nothing set), four from 7Gi (`large`'s and `petabyte`'s have 8Gi). With no memory limit, 4. The browser runner logs what it chose when it starts, and warns when values you set need more memory than its limit leaves. | `nil` (fitted) |
| `probes.<key>.syntheticMonitorMaxProcessTreeRssBytes` | Memory ceiling for each isolated worker and all browser descendants together, measured as their proportional set size (pages the browser's processes share count once). Unset, 1610612736 (1.5 GiB), or less where the browser runner's memory limit leaves less for the checks that run at once; it warns when that is under 1 GiB, as a browser usually takes 600 to 900 MiB. | `nil` (fitted) |
| `probes.<key>.syntheticMonitorMaxDiskBytes` | Writable disk ceiling for each isolated execution, including browser profiles, caches, IndexedDB, and OPFS. | `268435456` |
| `probes.<key>.syntheticMonitorTempStorageSizeLimit` | Pod-level `emptyDir` ceiling for `/tmp`, providing a backstop across all concurrent synthetic executions. Increase this when raising concurrency or the per-run disk ceiling. | `2Gi` |
| `probes.<key>.syntheticMonitorChromiumSandboxEnabled` | Require Chromium's OS sandbox. Enable only after installing a Playwright-compatible Localhost seccomp profile on every Probe node; launch fails closed when the sandbox is unavailable. | `false` |
| `probes.<key>.browserRunner.enabled` | Run a browser runner beside the probe in each of its pods. It holds the browsers of the probe's synthetic monitors: with `false`, the probe cannot check them. | `true` |
| `probes.<key>.browserRunner.port` | Port the browser runner listens on, on the pod's loopback address only. | `4100` |
| `probes.<key>.browserRunner.resources` | The browser runner's resources (limits, requests). Its memory limit decides how many synthetic checks run at once: one in 2Gi, two in 4Gi, four from 7Gi. Empty: requests 100m CPU and 256Mi memory and a 4Gi memory limit, or the `scale` profile's; a higher memory limit in `probes.<key>.resources` then counts here too, because the browsers ran in the probe's container up to 18.7.6. | `nil` |
| `probes.<key>.browserRunner.containerSecurityContext` | Laid over the chart-wide `containerSecurityContext`, or over `platform.preset`'s, for the browser runner. | `nil` |
| `probes.<key>.customCodeMonitorScriptTimeoutInMs` | Timeout for custom code monitor scripts.                              | `60000` |
| `probes.<key>.proxy.httpProxyUrl`                 | HTTP proxy URL for HTTP requests made by the probe (optional).        | `nil`   |
| `probes.<key>.proxy.httpsProxyUrl`                | HTTPS proxy URL for HTTPS requests made by the probe (optional).      | `nil`   |
| `probes.<key>.proxy.noProxy`                      | Comma-separated hosts that bypass the proxy (optional). A probe that sets none of these three takes the chart's [outbound proxy](#behind-an-outbound-proxy), when one is set. | `nil`   |
| `probes.<key>.additionalContainers`              | Additional containers to add to the probe pod.                        | `nil`   |
| `probes.<key>.resources`                          | The probe container's resources (limits, requests). Empty: requests 100m CPU and 256Mi memory and a 4Gi memory limit; see [Resources](#resources). Its synthetic monitors' browsers have `browserRunner.resources`. | `nil`   |
| `probes.<key>.dnsConfig`                          | Per-probe [`dnsConfig`](https://kubernetes.io/docs/concepts/services-networking/dns-pod-service/#pod-dns-config) override. Unset by default — the probe inherits the chart-wide `dnsConfig` (see below). A per-probe value fully replaces the chart-wide default (not merged). | `nil` (inherits chart-wide) |
| `probes.<key>.dnsPolicy`                          | Per-probe `dnsPolicy` override. Unset by default — inherits the chart-wide `dnsPolicy`. | `nil` (inherits chart-wide) |

Synthetic executions always run in short-lived processes and browser workers, in
a container of their own beside the probe's. That container runs as user `65532`
without any capability, so the workers share one user. The stock
`RuntimeDefault` seccomp profile keeps the chart portable but blocks the
user-namespace calls both browsers' additional OS sandbox layer requires:
Chromium's sandbox must then stay disabled, and Firefox falls back to its
seccomp-only sandbox. To enable that defense in depth, install a
CRI/OCI-compatible profile derived from your container runtime's default with
`clone`, `setns`, `unshare` **and `chroot`** allowed unconditionally in the
kubelet seccomp directory on every Probe node, then configure the matching path.
Firefox and Chromium both call `chroot` inside the user namespace they create.
A profile that allows the namespace but not `chroot` crashes every Firefox
content process (`Sandbox: chroot: EPERM`) and the Chromium zygote
(`Check failed: sys_chroot`), so every synthetic check fails. No capability is
needed for either call, and adding `SYS_CHROOT` does not help when the
profile omits `chroot`.
Do not use `packages/BrowserRunner/seccomp_profile.json` verbatim here: it contains
Moby-specific conditional fields for Docker Compose rather than Kubernetes CRI.

```yaml
probes:
  one:
    syntheticMonitorChromiumSandboxEnabled: true
    containerSecurityContext:
      seccompProfile:
        type: Localhost
        localhostProfile: profiles/oneuptime-playwright.json
```

> **Why probes have custom DNS settings.** Probes resolve mostly *external* hostnames. The Kubernetes default (`ndots:5` plus a multi-entry search list) turns every external lookup into ~7 DNS queries funneled through a single upstream resolver, which under load causes intermittent `getaddrinfo EAI_AGAIN` failures and false monitor-down alerts. The chart ships a **chart-wide `dnsConfig` default** (`ndots:1`, which removes the search-domain fan-out, plus public fallback nameservers `8.8.8.8`/`1.1.1.1`); `dnsPolicy` stays `ClusterFirst` so `*.svc.cluster.local` (the OneUptime API the probe calls) still resolves. Each probe inherits this fallback unless it sets its own `probes.<key>.dnsConfig`. On **air-gapped clusters** with no egress to public DNS, drop the chart-wide `nameservers` list (keep the `options` block) or set `dnsConfig: {}`.

> **IPv6 targets.** Chart probes run on the cluster's pod network, so they can reach IPv6 destinations only on a dual-stack or IPv6-only cluster. On an IPv4-only cluster, checks of IPv6 destinations fail on these probes (a Ping monitor's failure reason then says the probe cannot send IPv6 traffic). To check a probe, run `kubectl exec -n <namespace> deploy/<release>-probe-<key> -- ping -6 -c 1 2001:4860:4860::8888`: `1 received` means it has IPv6, and `Network is unreachable` means the pod has no IPv6 route. To monitor IPv6 destinations from an IPv4-only cluster, use a [custom probe](https://oneuptime.com/docs/probe/custom-probe#monitoring-ipv6-destinations) on a machine that has IPv6.

## Global Runner

Every install runs one global Runner of its own, on by default, as it runs its
own global probes. It runs the runbook JavaScript steps of every project that
uses global Runners (every project does, unless it turns them off under
**Runbooks > Runners**), each in an isolated-vm sandbox of its own that can
reach public internet addresses but no private, loopback, link-local or cloud
metadata address, and the AI code fixes of those projects. Bash, SSH and
Kubernetes steps, and a repository's own commands, never run on it: they run on
a Runner a project installs in its own network. See
[Global Runners](https://oneuptime.com/docs/runbooks/agents#global-runners).

The global Runner took over the AI code fixes of the shared Runner, which the
chart no longer runs: nothing under `runner:` is read any more (the schema still
accepts the block, so an old values file keeps upgrading), and its KEDA
settings go under `globalRunner.keda`.

It is the Runner image started with a fixed id and its own key, and it holds
nothing else: no cluster key (`ONEUPTIME_SECRET`), none of the server's
settings, no ServiceAccount token, and never the chart-wide `extraEnv`,
`extraVolumes` or `extraVolumeMounts` (those are written for the server's pods,
and this one runs every project's steps). The app, worker and migrate Job get
the same key as `GLOBAL_RUNNER_KEY` and keep the global Runner's row from it on
every boot.

| Parameter                              | Description                                                                 | Default |
|----------------------------------------|-----------------------------------------------------------------------------|---------|
| `globalRunner.enabled`                 | Run the bundled global Runner. Set to `false` to turn it off: the server then removes it, and projects use the global Runners a master admin adds (Admin Dashboard > Settings > Global Runners) and their own Runners. | `true` |
| `globalRunner.replicaCount`            | How many global Runners run. `0` turns it off, as `enabled: false` does. While KEDA scales it, KEDA decides how many run. | `1`     |
| `globalRunner.concurrency`             | How many steps each global Runner runs at the same time. A project runs at most three of its steps on global Runners at once, whatever this says. | `4` |
| `globalRunner.key`                     | The global Runner's key. Leave empty to have the chart generate one.        | `nil`   |
| `globalRunner.existingSecret.name`     | Read the key from a Secret you manage instead. See [Probe and Runner identity keys](#probe-and-runner-identity-keys). | `nil` |
| `globalRunner.existingSecret.passwordKey` | Key inside that Secret.                                                  | `nil`   |
| `globalRunner.resources`               | Pod resources (limits, requests). Empty: requests 100m CPU and 256Mi memory and a 1Gi memory limit; see [Resources](#resources). | `nil`   |
| `globalRunner.extraEnv`, `globalRunner.extraVolumes`, `globalRunner.extraVolumeMounts` | Extra environment variables and volumes for the global Runner alone. It takes `outboundProxy` (see [Behind an outbound proxy](#behind-an-outbound-proxy)); an `HTTPS_PROXY` set here, such as one from a Secret, wins. | `[]` |
| `globalRunner.keda.enabled`            | Scale the global Runner with KEDA on the AI code-fix tasks waiting for a Runner (`oneuptime_ai_agent_queue_size`, read from its own `/metrics/queue-size`). Needs `keda.enabled` too. | `false` |
| `globalRunner.keda.minReplicas`, `globalRunner.keda.maxReplicas` | The fewest and the most global Runners KEDA runs.  | `1`, `100` |
| `globalRunner.keda.queueSizeThreshold` | Waiting tasks per global Runner before KEDA adds one.                       | `5`     |
| `globalRunner.keda.pollingInterval`, `globalRunner.keda.cooldownPeriod` | Used only when `globalRunner.keda.minReplicas` is `0`: how often KEDA checks the queue to wake the global Runner from zero, and how long the queue must stay empty before KEDA scales it back to zero, in seconds. Above zero, `keda.behavior` sets how fast it scales. | `30`, `300` |
| `globalRunner.keda.fallback`           | Replicas KEDA keeps when it cannot read the queue (`replicas: 0` turns it off). | `{failureThreshold: 3, replicas: 1}` |

## Incidents & alerts

| Parameter                            | Description                                                                          | Default |
|--------------------------------------|--------------------------------------------------------------------------------------|---------|
| `incidents.disableAutomaticCreation` | Stop the incidents OneUptime opens by itself (useful during emergencies / alert overload): those of monitors, SLOs, alert rules, detection rules, threat intelligence feeds and Data Security. Open ones are still resolved, and incidents that a person, the API, a workflow or a step of a security playbook opens are not stopped. Once it is `false` again, whatever still holds opens its incident at its next check. | `false` |
| `alerts.disableAutomaticCreation`    | Stop the alerts OneUptime opens by itself (useful during emergencies / alert overload): those of monitors, SLOs, network sites, detection rules, threat intelligence feeds, Data Security, cloud and OpenStack budgets, commitments and required tags. Open ones are still resolved, and alerts that a person, the API or a workflow opens, and those of the Admin Dashboard's **Alert Destinations**, are not stopped. Once it is `false` again, whatever still holds opens its alert at its next check. | `false` |

## Queue dashboard

| Parameter                | Description                                                                                                        | Default |
|--------------------------|--------------------------------------------------------------------------------------------------------------------|---------|
| `queueDashboard.enabled` | Mount the queue inspector, a page of the background jobs in PostgreSQL, at `/worker/inspect/queue/<queueDashboard.secret>`. Requires a non-empty `secret`. | `false` |
| `queueDashboard.secret`  | URL path segment used to reach the queue dashboard. Set to a long random string. Not mounted while empty. Kept in the Secret `<release>-integrations`, which the pods read. | `nil`   |
| `queueDashboard.existingSecret.name` | A Secret of yours that holds it instead, under `existingSecret.secretKey` (empty: `secret`). Takes the place of `secret`. See [Integration credentials](#integration-credentials). | `nil`   |

## Security & scheduling

The chart gives each container what it needs and no more (see
[What each container may do](#what-each-container-may-do) below). On a cluster
that enforces Pod Security, set `platform.preset` (see
[Pod Security](#pod-security) below). The contexts below are the Kubernetes
`securityContext` of the pods and containers the chart runs. They are laid over
the chart's own settings, key by key, and win. A service's own
`podSecurityContext` or `containerSecurityContext` replaces the chart-wide one.

| Parameter                  | Description                | Default |
|----------------------------|----------------------------|---------|
| `platform.preset`          | `restricted`, `openshift` or `gke-autopilot`: runs every pod under Pod Security `restricted`, OpenShift's `restricted-v2` SCC or GKE Autopilot. `none` leaves the chart's own security settings out, as in earlier releases. | `""` |
| `podSecurityContext`       | Pod security context.      | `{}`    |
| `containerSecurityContext` | Container security context.| `{}`    |
| `automountServiceAccountToken` | Whether the pods that ask the Kubernetes API nothing get their service account's token: OneUptime's services, nginx, PgBouncer and the datastores. Empty: they do not, except for the services that run as a service account you name (`serviceAccount`), whose token stays as that account has it. Set it to `true` where something you add to the pods reads the token, such as a service mesh's sidecar. | `null` |
| `probeContainerSecurityContext` | Probe-only container security defaults, merged beneath chart-wide and per-probe overrides: `allowPrivilegeEscalation: false`, `RuntimeDefault` seccomp and one capability, `NET_BIND_SERVICE`, for receivers on ports below 1024. The probe runs as its image's user, `65532`, and pings without raw sockets: see [What each container may do](#what-each-container-may-do). Not used under `platform.preset`. Its pod's `fsGroup` is that user's group, unless you set another, so the probe reads the files of a Secret whatever their `defaultMode`. | see `values.yaml` |
| `probes.<key>.serviceAccountName` | The service account a probe's pods run as. Empty: the namespace's default. | `""` |
| `nodeSelector`             | Node selector.             | `{}`    |
| `tolerations`              | Tolerations.               | `[]`    |
| `affinity`                 | Affinity.                  | `{}`    |
| `topologySpreadConstraints` | Topology spread constraints for the stateless services. A constraint without a `labelSelector` is scoped to each service's own pods. | `[]` |
| `<service>.affinity`       | Affinity for one service. Replaces the chart-wide `affinity`. | `{}` |
| `<service>.topologySpreadConstraints` | Topology spread constraints for one service. Replaces the chart-wide list. | `[]` |

`<service>` is any of `app`, `home`, `nginx`, `worker`, `criticalWorker`,
`globalRunner`, `telemetryWriter`, `probes.<name>` or `testServer`. `pgbouncer` takes
`pgbouncer.topologySpreadConstraints` too, but like its `affinity`, `tolerations`
and `nodeSelector` it never inherits the chart-wide value. A service's value
replaces the chart-wide one; the two are not merged.

### What each container may do

Without any value, every container the chart runs has no privilege escalation
(but the global Runner's, below) and the `RuntimeDefault` seccomp profile, and:

| Containers | User | Capabilities | Root file system |
|------------|------|--------------|------------------|
| OneUptime's services, the migrate Job, the doctor CronJob, the `helm test` pod | `1000` | none | read-only |
| nginx | `101` | none | read-only |
| PgBouncer | `70` | none | read-only |
| The probe | `65532` | `NET_BIND_SERVICE` (`probeContainerSecurityContext`) | read-only |
| The probe's browser runner | `65532` | none | writable |
| The chart's kubectl Jobs, Home, the SIP voice gateway | `1000` | none | writable |
| Valkey | `999` | none | writable |
| The global Runner | `1000` | `SETUID`, `SETGID` and `KILL`, for the launcher that gives each step a user of its own. It may escalate for the same reason. | writable |
| PostgreSQL, ClickHouse, ClickHouse Keeper, ClamAV, and Valkey with `valkey.master.persistence.enabled` | They start as root, as their images do, give their volume to a user of their own and switch to it. | `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `KILL`, `SETGID` and `SETUID`, which that start takes | writable |

vLLM gets no privilege escalation and nothing more: its image runs as root, and
what a GPU's libraries ask of the kernel differs by vendor.

- **The databases start as root on purpose.** An install's volumes keep the owner
  their files have, whichever image runs. To run a database as its own user from
  the start, name the user its image has:

  ```yaml
  postgresql:
    primary:
      podSecurityContext:
        runAsNonRoot: true
        runAsUser: 999
        runAsGroup: 999
        fsGroup: 999
        fsGroupChangePolicy: OnRootMismatch
  ```

  [Pod Security](#pod-security) lists the users, and `platform.preset: restricted`
  sets them all.
- **The probe has no raw sockets**, the `NET_RAW` capability, which Pod Security
  `baseline` refuses. Two sysctls of its pod let its user ping
  (`net.ipv4.ping_group_range`) and open ports below 1024
  (`net.ipv4.ip_unprivileged_port_start`, from Kubernetes 1.24), so every monitor,
  traceroute and network scan works without. Only packet captures need raw
  sockets, and those run on a
  [custom probe](https://oneuptime.com/docs/probe/packet-capture), never on the
  chart's.
- **A read-only root file system** comes with a `/tmp` of the pod's own, an
  `emptyDir` on the node's disk, unless your `extraVolumeMounts` mount one there.
- **No token.** The pods that ask the Kubernetes API nothing get no service
  account token (`automountServiceAccountToken`). The chart's kubectl Jobs and the
  doctor CronJob keep theirs, whose rights are in a Role of their own.
- **What you set wins.** A context of yours is laid over these settings key by key,
  and `null` takes a key out: `app.containerSecurityContext.readOnlyRootFilesystem:
  false` for a script that writes to the app's image, for example. A container that
  you run as root keeps its capabilities and its root file system.
- **On OpenShift** the chart sets none of this without `platform.preset: openshift`:
  the cluster's SCCs give each pod its user, its capabilities and its seccomp
  profile.
- **`platform.preset: none`** turns all of it off, as in earlier releases.

There is no CPU limit on purpose. A limit does not protect a neighbour, which the
CPU requests do already: Kubernetes stops a container that reached it for the rest
of each 100 ms, however idle the node is, and every request that container is
answering waits. Scanners that ask for one (such as KICS and Trivy) rate it as
information or low. Set `<service>.resources.limits.cpu` where a policy of yours
requires it.

### Pod Security

A namespace that enforces Pod Security `baseline`, the level many platforms apply
by default, takes every pod of the chart as it is, but for nginx's with
`nginx.sysctlTuning`, whose init container is privileged. One that enforces
`restricted` refuses the datastores' pods and the global Runner's. Kubernetes then
creates no pod, and the only trace is a `FailedCreate` event on the ReplicaSet.
When the install's notes find such a namespace, they say so.

`platform.preset` gives every pod the chart renders the fields `restricted` asks
for: the services, the datastores, the init containers, the hook Jobs, the
CronJobs and the `helm test` pod.

| Preset          | What it does |
|-----------------|--------------|
| `restricted`    | Pod Security `restricted`. Each pod runs as the user its image's own processes run as, never root, with the `RuntimeDefault` seccomp profile, no privilege escalation and every capability dropped. |
| `openshift`     | The same, but each pod's user, group and `fsGroup` are left to OpenShift's `restricted-v2` SCC, which assigns them from the namespace's range. |
| `gke-autopilot` | The same as `restricted`. GKE Autopilot accepts it. |

```bash
kubectl label namespace oneuptime pod-security.kubernetes.io/enforce=restricted
helm upgrade --install oneuptime oneuptime/oneuptime --namespace oneuptime \
  --values values.yaml --set platform.preset=restricted
```

Under `restricted` and `gke-autopilot` the pods run as these users, the ones the
images run their own processes as, so the data volumes keep working with the
files they already have:

| Pods | User and group |
|------|----------------|
| OneUptime's services, Home, the migrate Job, the `helm test` pod | `1000` (`node`) |
| The probe, with its browser runner | `65532` (`nonroot`) |
| The global Runner, and the chart's kubectl Jobs (the Runner image, or `image.overrides.kubectl`) | `1000` (`node`) |
| nginx | `101` |
| PostgreSQL | `999` (`70` for an `alpine` image) |
| ClickHouse and ClickHouse Keeper | `101` |
| Valkey | `999`, group `1000` (`999` for a Debian image) |
| PgBouncer | `70` |
| ClamAV | `100`, group `101` |

The datastores also get `fsGroupChangePolicy: OnRootMismatch`: the first start
after you turn a preset on gives their volume to that group, and later starts do
not walk it again. A context you set is laid over the preset's, key by key, and
wins: for example `postgresql.primary.podSecurityContext.runAsUser` for an image
of your own.

What changes under a preset:

- **The probe** runs without any capability (`probeContainerSecurityContext` is
  not used), and works as it does without a preset: the two sysctls of its pod,
  safe ones that every level allows, let its user ping and open ports below 1024.
  Where ICMP still fails, the Admin Dashboard's OneUptime Health shows that the
  probe cannot ping.
- **The global Runner** runs each step as the Runner's own user: switching users
  needs the `SETUID` and `SETGID` capabilities. The Runner's log says so.
- **ClamAV** starts with its image's entrypoint for a user other than root,
  `/init-unprivileged`.
- **What it cannot run is refused** when the chart renders, with what to set
  instead: `nginx.sysctlTuning` (a privileged init container), vLLM without a
  `vllm.podSecurityContext` (its image runs as root) and `cronJobs.e2e`. Under
  `restricted`, so is a capability your values add to a container, other than
  `NET_BIND_SERVICE`: Pod Security takes no pod with it.

**With `highAvailability`.** The operators it installs bring their own security
contexts. KEDA's and CloudNativePG's meet `restricted`. Altinity's ClickHouse
operator runs as its image's user, `nobody`, which Kubernetes cannot check by
name, so under `restricted` the chart asks for these values:

```yaml
altinity-clickhouse-operator:
  podSecurityContext:
    runAsNonRoot: true
    runAsUser: 65534
    runAsGroup: 65534
    seccompProfile:
      type: RuntimeDefault
  operator:
    containerSecurityContext:
      allowPrivilegeEscalation: false
      capabilities:
        drop: ["ALL"]
  metrics:
    containerSecurityContext:
      allowPrivilegeEscalation: false
      capabilities:
        drop: ["ALL"]
  crdHook:
    containerSecurityContext:
      runAsNonRoot: true
      runAsUser: 65534
      allowPrivilegeEscalation: false
      capabilities:
        drop: ["ALL"]
      seccompProfile:
        type: RuntimeDefault
```

Under `openshift`, CloudNativePG's operator asks for user `10001`, which
`restricted-v2` refuses; the chart asks you to leave the user to OpenShift:

```yaml
cloudnative-pg:
  containerSecurityContext:
    runAsUser: null
    runAsGroup: null
```

### A probe in a namespace of its own

You may want a probe apart from OneUptime's own pods: in a namespace with other
network policies, or in another cluster. Install the chart a second time there,
with the probe alone:

```yaml
# probe-values.yaml
probes:
  one:
    name: "Branch office"
    # OneUptime's app by its name in the cluster, or, from another cluster, the
    # address people open OneUptime at.
    oneuptimeUrl: http://oneuptime-app.oneuptime.svc.cluster.local:3002

# The key a new probe registers with: OneUptime's own.
externalSecrets:
  registerProbeKey:
    existingSecret:
      name: oneuptime-register-probe-key
      passwordKey: register-probe-key

# Everything else runs in OneUptime's own release.
app:
  enabled: false
nginx:
  enabled: false
globalRunner:
  enabled: false
postgresql:
  enabled: false
clickhouse:
  enabled: false
valkey:
  enabled: false
migrate:
  enabled: false
doctor:
  schedule:
    enabled: false
testHook:
  enabled: false
```

```bash
kubectl create namespace oneuptime-probes
kubectl create secret generic oneuptime-register-probe-key --namespace oneuptime-probes \
  --from-literal=register-probe-key="$(kubectl get secret oneuptime-secrets --namespace oneuptime \
    -o jsonpath='{.data.register-probe-key}' | base64 --decode)"
helm install oneuptime-probes oneuptime/oneuptime --namespace oneuptime-probes \
  --values probe-values.yaml
```

The probe then shows in the Admin Dashboard under **Settings → Global Probes**, as
the others do. If it takes the place of the first release's, set
`probes.one.enabled: false` there. Upgrade both releases together.

A probe for one project needs none of this: a
[custom probe](https://oneuptime.com/docs/probe/custom-probe) runs from a manifest
of its own, in any namespace.

### Spreading replicas across nodes

Kubernetes only weakly prefers to spread a Deployment's pods across nodes, and
"this node already has the image" usually outweighs it. Two replicas of a
service can end up on one node, and draining that node in a node-pool upgrade,
or losing it, then takes the service down.

`deployment.spreadReplicasAcrossNodes` (on by default) gives every stateless
service a soft rule that spreads its replicas across nodes. For `app` it
renders:

```yaml
topologySpreadConstraints:
  - maxSkew: 1
    topologyKey: kubernetes.io/hostname
    whenUnsatisfiable: ScheduleAnyway
    labelSelector:
      matchLabels:
        app: oneuptime-app
    matchLabelKeys:
      - pod-template-hash
```

- `whenUnsatisfiable: ScheduleAnyway` makes it a strong preference, not a
  requirement. Pods still schedule on a single-node cluster, or when only one
  node has room, so it never blocks a rollout.
- `matchLabelKeys: [pod-template-hash]` counts each rollout's pods on their own.
  Counted together with the old pods, the second new pod could join the first
  on the node that already pulled the new image. It is added on Kubernetes 1.27
  and later only.
- There is no zone rule by default. A pod that declares spread constraints
  replaces the scheduler's built-in ones, and the scheduler then ignores every
  node that lacks one of the constraints' labels, so a zone rule would turn the
  spreading off on clusters whose nodes have no zone label.

Which rule a service gets: its own `<service>.topologySpreadConstraints`, else
the chart-wide `topologySpreadConstraints` (except for `pgbouncer`), else the
default above. Set `deployment.spreadReplicasAcrossNodes: false` to render no
default. Any of these changes the pod template, so the pods roll once.

A constraint you write without a `labelSelector` gets the service's own one,
and on Kubernetes 1.27 and later also `matchLabelKeys: [pod-template-hash]`
unless it lists `matchLabelKeys` of its own. So one chart-wide entry spreads
every service separately. On a multi-zone cluster, spread across zones as well
(the list replaces the default, so keep the node rule):

```yaml
topologySpreadConstraints:
  - maxSkew: 1
    topologyKey: kubernetes.io/hostname
    whenUnsatisfiable: ScheduleAnyway
  - maxSkew: 1
    topologyKey: topology.kubernetes.io/zone
    whenUnsatisfiable: ScheduleAnyway
```

Spreading only protects a service that runs more than one replica. Pair it with
`podDisruptionBudget.enabled: true`, which stops a node drain from evicting
every replica at once.

## Extra environment variables and volumes

Every workload the chart runs takes `extraEnv`, `extraVolumes` and
`extraVolumeMounts`. They are passed through to the pod spec verbatim, so
anything Kubernetes accepts in an `EnvVar`, `Volume` or `VolumeMount` works.
They are empty by default and render nothing at all, so an install that does not
set them is unaffected.

Set them at the top level to apply to every workload, or under a single service
to apply to just that one:

| Parameter                        | Description                                                                      | Default |
|----------------------------------|----------------------------------------------------------------------------------|---------|
| `extraEnv`                       | Extra environment variables added to every workload.                             | `[]`    |
| `extraVolumes`                   | Extra pod volumes added to every workload.                                       | `[]`    |
| `extraVolumeMounts`              | Extra container volume mounts added to every workload.                           | `[]`    |
| `<service>.extraEnv`             | Extra environment variables for one service, added to the chart-wide list. One of the same `name` replaces the chart-wide entry. | `[]`    |
| `<service>.extraVolumes`         | Extra pod volumes for one service, added to the chart-wide list. One of the same `name` replaces the chart-wide entry. | `[]`    |
| `<service>.extraVolumeMounts`    | Extra container volume mounts for one service, added to the chart-wide list. One at the same `mountPath` replaces the chart-wide entry. | `[]`    |

`<service>` is any of `app`, `worker`, `criticalWorker`, `probes.<name>`,
`home`, `telemetryWriter`, `nginx`, `pgbouncer`, `testServer`, `migrate`,
`vllm` or `cronJobs.e2e`. The bundled global Runner (`globalRunner`) takes only its own
lists, never the chart-wide ones: see [Global Runner](#global-runner).

A service's list is **merged** with the chart-wide one: the entries of both are
kept. An entry in the service's list with the same `name` as a chart-wide one
(the same `mountPath`, for a mount) replaces it, so the pod never gets two
volumes of one name, which the API server would refuse. A service cannot drop a
chart-wide entry, only replace it by name: a service's list set to `[]` keeps
the chart-wide list. When only some services should get an entry, set it under
each of them rather than chart-wide. The chart's own test,
`tests/extra-env-volumes-precedence_test.yaml`, holds the rule.

`extraEnv` entries are appended after the variables the chart sets itself, so
Kubernetes — which applies the last entry for a repeated name — uses yours. Of
`LOG_LEVEL`, `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`, `HTTPS_PROXY`,
`HTTP_PROXY`, `NO_PROXY` and `POSTGRES_VOLUME_SIZE_BYTES`, the chart then writes
no entry of its own, so the pod has one.
A `LOG_LEVEL` there, the way to give one service its own level before
`<service>.logLevel`, still wins over `logLevel` and the service's own; the
notes and **OneUptime Health** name the pods where it does, and moving the level
to those values lets them set it again. Two
names are worth not repeating: `DISABLE_QUEUE_WORKERS` is what makes a pod a
`worker` rather than an API pod (and the reverse on `telemetryWriter`), so
setting it chart-wide silently changes what those tiers do. `WORKER_QUEUES`
is another: the chart sets it on the `app`, `worker` and `criticalWorker`
pods while the [critical worker tier](#critical-worker-tier) runs, and set
chart-wide it replaces what each of those tiers takes, putting paging back
on pods a telemetry flood slows.

The cache variables are a trap of their own: since 13.0.0 the app reads
`VALKEY_*` and only falls back to `REDIS_*`, so an `extraEnv` entry named
`REDIS_HOST` still wins the `REDIS_HOST` slot and is then **ignored**, because
the chart also sets `VALKEY_HOST` to its own cache. Override `VALKEY_HOST`,
`VALKEY_PORT`, `VALKEY_PASSWORD`, `VALKEY_DB`, `VALKEY_USERNAME` and
`VALKEY_TLS_*` instead — or, better, use the
`externalValkey:` block, which is the supported way to point at a cache this
chart does not run. `helm install` warns about chart-wide `REDIS_*` entries it
finds; it cannot see per-service ones.


The bundled databases (`postgresql`, `valkey`, `clickhouse` and the ClickHouse
Keeper), the `cronJobs.cleanup` jobs and the scheduled doctor
(`doctor.schedule`) deliberately do not take these. The
databases are servers rather than clients, already expose their TLS and tuning
settings as first-class values, and have operator-managed twins whose pods come
from a CR rather than from these templates — so the setting would apply to only
half of an install. The cleanup jobs and the doctor run kubectl against the
in-cluster API server, which is trusted through the ServiceAccount CA; the
doctor's only other connections are to the release's own app, over the
cluster's network.

### Example: trust an internal CA

`ssl.trustedCaBundle` does this with one value, the global Runner and the
browsers of synthetic monitors included: see
[Trust your own certificate authority](#trust-your-own-certificate-authority).
Before that value, these lists were the way, and an install that uses them
keeps working: an entry of the same name, or a mount at the same path, wins
over the one `ssl.trustedCaBundle` adds. They also reach the pods that
`ssl.trustedCaBundle` leaves out, which do not run OneUptime's code:
pgbouncer and vLLM.

OneUptime's services, Rust and Node.js alike, add the certificates
`NODE_EXTRA_CA_CERTS` names to the public ones they trust (#14233), so
pointing it at a mounted bundle is enough for every outbound TLS call —
webhooks, SMTP, custom monitors, an internal container registry, an OIDC
provider with a private issuer.

Put the bundle in a ConfigMap first:

```console
kubectl create configmap internal-ca-bundle -n oneuptime --from-file=ca.crt=/path/to/internal-ca.crt
```

Then, in your `values.yaml`:

```yaml
extraVolumes:
  - name: internal-ca
    configMap:
      name: internal-ca-bundle
extraVolumeMounts:
  - name: internal-ca
    mountPath: /etc/ssl/internal
    readOnly: true
extraEnv:
  - name: NODE_EXTRA_CA_CERTS
    value: /etc/ssl/internal/ca.crt
```

That reaches app, worker, every probe, home, telemetry-writer, nginx,
pgbouncer, test-server, the migrate Job and the e2e cron in one setting. The
migrate Job matters here: it talks to Postgres and ClickHouse before any app pod
does, so a CA it cannot see fails the install rather than degrading it. The
bundled global Runner never takes the chart-wide lists: when its JavaScript
steps or AI code fixes need the CA too, set the same three under
`globalRunner.extraVolumes`, `globalRunner.extraVolumeMounts` and
`globalRunner.extraEnv`.

`NODE_EXTRA_CA_CERTS` covers every outbound call OneUptime's own code makes,
in its Rust and its Node.js services alike (#14233). As they start, the
probes also give the file it names to the browsers of synthetic monitors. The
browser of the e2e cron does not read it.

Confirm what an upgrade would actually change before you run it:

```console
helm template my-oneuptime oneuptime/oneuptime -f values.yaml | grep -c NODE_EXTRA_CA_CERTS
```

### Example: the Node.js heap

The test server runs Node.js, which sizes its heap to the container's memory
limit when it starts: three quarters of `testServer.resources.limits.memory`,
at least 256 MB and at most 8096 MB, and 8096 MB when the container has no
limit. The quarter left is for the memory Node.js uses outside its heap. So
to give it more heap, raise its memory limit, and the heap follows: see
[Resources](#resources) for its default.

To choose the heap yourself, set `--max-old-space-size` (in MB) in its
`NODE_OPTIONS`. It comes after the one it derives from its limit, and Node.js
takes the last one, so yours wins:

```yaml
testServer:
  resources:
    limits:
      memory: 2Gi
  extraEnv:
    - name: NODE_OPTIONS
      value: --max-old-space-size=1024
```

The app, worker, critical worker, ingest, telemetry writer, migrate Job,
home, nginx's certificate sidecar, probes and global Runner run Rust, which
has no heap to size: the memory limit caps what each uses, and
`NODE_OPTIONS` does not change it. The chart no longer has the
`<service>.nodeMaxHeapMb` values that sized their Node.js heaps: one your
values still set does nothing, and the install notes name it.

### Example: libuv's threadpool

`UV_THREADPOOL_SIZE` sized Node.js's libuv threadpool in the services the App
image runs (app, worker, ingest and telemetry-writer) and in the probes. They
run Rust now, which has no libuv threadpool, so it does nothing for them, and
an `extraEnv` entry that sets it can go.

Each Rust service runs its work on as many threads as the whole CPUs it may
use: those of its CPU limit (`<service>.resources.limits.cpu`,
`probes.<name>.resources.limits.cpu`), rounded down and at least one, and the
node's when it has no limit. To choose the number yourself, set
`TOKIO_WORKER_THREADS` in the service's `extraEnv`, or in the probe's:

```yaml
app:
  extraEnv:
    - name: TOKIO_WORKER_THREADS
      value: "8"
probes:
  one:
    extraEnv:
      - name: TOKIO_WORKER_THREADS
        value: "4"
```

It takes a whole number above 0: any other value stops the service as it
starts.

## Migration Job annotations

The Job that runs the database migrations takes annotations of its own, for the
Job and for its pod. Both are empty by default and render nothing.

| Parameter                | Description                           | Default |
|--------------------------|---------------------------------------|---------|
| `migrate.annotations`    | Annotations on the migrate Job.       | `{}`    |
| `migrate.podAnnotations` | Annotations on the migrate Job's pod. | `{}`    |

Annotation values are strings: quote `"false"`, `"true"` and numbers, or
`helm install` refuses the value and names the key.

With `migrate.hook: true` the chart makes the Job a Helm hook and writes its
`helm.sh/hook`, `helm.sh/hook-weight` (`"-5"`) and `helm.sh/hook-delete-policy`
(`before-hook-creation`) annotations. A `helm.sh/hook-weight` or
`helm.sh/hook-delete-policy` in `migrate.annotations` replaces the chart's.
`helm.sh/hook` itself is refused there: set `migrate.hook` instead, which also
decides whether the new pods wait for the Job (see
[New pods and pending schema migrations](../../../Docs/Postgres.md#new-pods-and-pending-schema-migrations)).

**A service mesh.** A sidecar injected into the Job's pod, such as Istio's or
Linkerd's, can keep the pod running after the migrations finish, so the Job
never completes, and its traffic redirection can keep the Job's init container
from reaching Postgres. Keep the mesh out of the Job's pod:

```yaml
migrate:
  podAnnotations:
    sidecar.istio.io/inject: "false" # Linkerd: linkerd.io/inject: disabled
```

The app, worker, telemetry-writer and nginx pods wait for PostgreSQL in an
init container too, before their process connects to it. Theirs gives way to a
mesh by itself: when neither PostgreSQL nor the Kubernetes API answers, as
behind a sidecar that is not running yet, it starts the process, which connects
through the sidecar once it runs.

**Argo CD.** Argo CD renders the chart with `helm template`, so the Job is
named `<release>-migrate-1` on every sync, and Kubernetes does not let the pod
template of an existing Job change: a sync of a new version fails until the
Job is deleted, `migrate.ttlSecondsAfterFinished` after it finished, and from
then on the application shows OutOfSync until a sync creates the Job again.
With `gitops: argocd` the chart makes the Job an Argo CD `Sync` hook, which
Argo CD deletes and creates again on each sync, with these annotations (unless
`migrate.annotations` names an Argo CD hook of its own, or `migrate.hook` is
`true`). Without `gitops: argocd`, set them yourself:

```yaml
migrate:
  annotations:
    argocd.argoproj.io/hook: Sync
    argocd.argoproj.io/hook-delete-policy: BeforeHookCreation
```

The other way is `migrate.gitopsSafeNaming: true`, which names the Job from the
app image and the chart version: each new version gets a Job of its own, and a
sync of the same version leaves it as it is. The application still shows
OutOfSync once `migrate.ttlSecondsAfterFinished` has deleted the finished Job,
until a sync runs it again, and with pruning off the Jobs of older versions
stay until that setting deletes them too.

Use `Sync` with `migrate.hook: false` (the default), so the Job runs while the
new pods start and wait for it. A `PreSync` hook runs before anything else is
applied, so on a first sync it starts before the Secrets and the database it
needs exist; a `PostSync` hook runs only once every pod is Healthy, which the
waiting pods are not until the migrations are in.

## Local AI (vLLM)

Run a local, OpenAI-compatible LLM server in-cluster for OneUptime's AI
features. See the full [Local AI with vLLM](ai-vllm.md) guide.

| Parameter                                              | Description                                                                                     | Default |
|--------------------------------------------------------|-------------------------------------------------------------------------------------------------|---------|
| `vllm.enabled`                                         | Deploy a vLLM server (requires NVIDIA GPU nodes).                                                | `false` |
| `vllm.image.repository` / `vllm.image.tag`             | vLLM image to run. The image is ~10GB+, so the first pull can take several minutes.             | `vllm/vllm-openai` / pinned |
| `vllm.model`                                           | HuggingFace model id to serve. The default is small, Apache-2.0 licensed and not gated.         | `Qwen/Qwen2.5-1.5B-Instruct` |
| `vllm.servedModelName`                                 | Optional model alias exposed on `/v1/models`. If empty, use the full model id.                  | `""`    |
| `vllm.toolCalling.enabled` / `vllm.toolCalling.parser` | Enable OpenAI tool/function calling. Required for the AI copilot & agents. Parser is model-family specific (`hermes` for Qwen). | `true` / `hermes` |
| `vllm.apiKey`                                           | Optional API key guarding `/v1/*`. If unset, the server is unauthenticated (in-cluster only).   | `""`    |
| `vllm.huggingFace.token`                               | HuggingFace token for gated models (e.g. `meta-llama/*`). Not needed for the default model.     | `""`    |
| `vllm.persistence.enabled` / `vllm.persistence.size`   | Persistent cache for model weights and compile artifacts (one PVC per replica).                 | `true` / `50Gi` |
| `vllm.resources`                                       | Pod resources. Defaults request one `nvidia.com/gpu`.                                            | see `values.yaml` |
| `vllm.nodeSelector` / `vllm.tolerations`               | Schedule vLLM onto your GPU nodes.                                                               | `{}` / `[]` |

## Worker tier

Optional deployment that runs the queues' consumers (telemetry processing, the
background and cron jobs, workflows and runbooks), so the `app` pods only serve
requests. The `small`, `medium`, `large` and `petabyte` scale profiles turn it
on. Its pods start the queues' consumers alone: no API, UI, docs or MCP routes,
and no OTLP gRPC or MQTT listener, none of which anything reaches on them.

| Parameter                 | Description                                                                                                                   | Default  |
|---------------------------|-------------------------------------------------------------------------------------------------------------------------------|----------|
| `worker.enabled`          | Deploy the tier. The `app` pods then stop consuming the queues (`DISABLE_QUEUE_WORKERS=true`).                                | `false`, or the scale profile's |
| `worker.role`             | The App role of its pods (`APP_ROLE`). `worker` starts the queues' consumers alone; `all` starts every feature set, as worker pods did up to 18.3.0. | `worker` |
| `worker.enabledFeatures`  | Comma-separated feature sets to start instead of the role's, such as `workers,workflow,runbook`.                               | `""`     |

## Critical worker tier

Worker pods of their own for the queues that page the on-call and open
incidents: on-call paging and escalations (`WorkerCritical`), the probes'
results (`MonitorIngest`), the telemetry monitors' evaluations
(`TelemetryMonitorEvaluation`) and new incidents' and alerts' follow-ups
(`RecordCreatedFollowUp`). While they run, the `app` and `worker` pods are
given `WORKER_QUEUES=-critical` and leave those queues to them, so a flood of
telemetry, which the workers take, cannot slow paging: the oldest job on those
queues waits on the critical workers alone. Subscriber notifications stay with
the workers.

The `medium`, `large` and `petabyte` scale profiles turn the tier on. `small`,
and an install with no profile, leave it off and run as before: every pod that
consumes queues consumes them all. The pods run the App image in the
`critical-worker` role (`APP_ROLE`): the critical queues' consumers alone, and
an HTTP port for their health probes and KEDA's `/metrics/queue-size`.

While `keda.enabled` is on, KEDA scales them on the backlog of the critical
queues alone, read from their own `/metrics/queue-size`, never below two pods;
the workers' trigger counts every queue but those. Otherwise they get an HPA
as the workers do, with the global `autoscaling` block, or `replicaCount`
pods. A PodDisruptionBudget keeps a node drain from taking them all at once.

| Parameter                                  | Description | Default |
|--------------------------------------------|-------------|---------|
| `criticalWorker.enabled`                   | Run the tier. Unset follows the scale profile: on from `medium` up. `true` runs it with any profile or none, `false` keeps it off. | unset |
| `criticalWorker.replicaCount`              | Pods while neither KEDA nor an HPA scales them. | `2` |
| `criticalWorker.priorityClassName`         | A PriorityClass of your cluster for these pods, so that the scheduler places them, and keeps them, ahead of others when the nodes run short. | `""` |
| `criticalWorker.logLevel`                  | `LOG_LEVEL` of these pods alone. Empty follows `logLevel`. | `nil` |
| `criticalWorker.keda.enabled`              | Scale the tier with KEDA. Unset follows `keda.enabled` under a scale profile. | unset |
| `criticalWorker.keda.minReplicas`, `criticalWorker.keda.maxReplicas` | The fewest and the most pods KEDA runs. | `2`, `20` |
| `criticalWorker.keda.queueSizeThreshold`   | Jobs waiting on the critical queues per pod before KEDA adds one. | `10` |
| `criticalWorker.podDisruptionBudget.enabled` | Keep a PodDisruptionBudget for the tier. | `true` |

The chart names no PriorityClass by default: one is cluster-wide, and
creating it takes rights over the whole cluster that an install limited to its
namespace lacks. To schedule the critical workers ahead of OneUptime's other
pods, which have none, create one and name it:

```yaml
apiVersion: scheduling.k8s.io/v1
kind: PriorityClass
metadata:
  name: oneuptime-critical
value: 1000
description: OneUptime's critical workers, which page the on-call.
```

```yaml
criticalWorker:
  priorityClassName: oneuptime-critical
```

The tier takes the worker's telemetry and ClickHouse settings
(`worker.telemetryConcurrency`, `worker.telemetryFanIn*`,
`worker.clickhouse*`) and its own `resources`, `nodeSelector`, `affinity`,
`topologySpreadConstraints`, `extraEnv` and the rest, as the worker does: see
`values.yaml`. The same split works on any install without the chart: set
`WORKER_QUEUES=critical` on the processes that should take those queues and
`WORKER_QUEUES=-critical` on the others.

## Telemetry writer tier

Optional fixed-size deployment that owns all telemetry ClickHouse inserts.
When enabled, app/worker pods ship their batched inserts to it over
cluster-key-authenticated HTTP instead of inserting directly, so telemetry
ingest workers can scale out without adding ClickHouse insert concurrency
(which stays at `replicaCount × telemetryFanInMaxConcurrentInserts`). See
[Sizing ClickHouse inserts](#sizing-clickhouse-inserts) below.

The `medium`, `large` and `petabyte` scale profiles turn it on, since their
workers autoscale. `small` leaves it off: its one worker, which does not
autoscale, makes at most 4 inserts at once already, so the tier would bound
nothing and only cost a pod and a round trip for every batch. Set
`telemetryWriter.enabled: true` to run it with `small` too, for example once
you autoscale the workers.

| Parameter                                            | Description                                                                                          | Default |
|------------------------------------------------------|------------------------------------------------------------------------------------------------------|---------|
| `telemetryWriter.enabled`                            | Deploy the tier and route app/worker telemetry inserts through it.                                   | `false` |
| `telemetryWriter.replicaCount`                       | Fixed pod count — a ClickHouse capacity decision, not a demand one. Never autoscaled on queue depth. | `2` |
| `telemetryWriter.role`                               | The App role of its pods (`APP_ROLE`). `telemetry-writer` starts the Telemetry feature set alone, which mounts the insert endpoint; `all` starts every feature set, as these pods did up to 18.3.0. | `telemetry-writer` |
| `telemetryWriter.enabledFeatures`                    | Comma-separated feature sets to start instead of the role's.                                         | `""` |
| `telemetryWriter.autoscaling.enabled`                | Opt-in CPU/memory HPA (explicit enable only — the global `autoscaling` block never applies here). Requires `resources.requests`. | `false` |
| `telemetryWriter.keda.enabled`                       | Opt-in KEDA scaling on the tier-wide shed rate (429s over ~2 min, Valkey-backed); optional CPU/memory triggers compose. | `false` |
| `telemetryWriter.keda.shedCountThreshold`            | Sheds in the last ~2 minutes per replica before scaling up.                                          | `100` |
| `telemetryWriter.telemetryFanInMaxConcurrentInserts` | Concurrent ClickHouse INSERTs per pod. Cluster-wide = replicas × this.                               | `4` |
| `telemetryWriter.maxInflightRequests`                | Insert requests served concurrently per pod before shedding with 429 (bounds pod memory).            | `100` |
| `telemetryWriter.telemetryFanIn*`                    | Same batching/retry knobs as `worker.telemetryFanIn*`.                                               | see `values.yaml` |
| `telemetryWriter.clickhouseMaxOpenConnections` / `telemetryWriter.clickhouseIngestMaxOpenConnections` | Per-pod ClickHouse pool ceilings.                                    | `100` / inherit |

### Sizing ClickHouse inserts

Every pod that ingests telemetry (the `worker` pods, or the `app` pods while
`worker.enabled` is false) gathers its rows into a few large inserts, so those
pods can scale out without sending ClickHouse one insert per request. Each pod
runs at most `telemetryFanInMaxConcurrentInserts` (4) inserts at once, so
ClickHouse sees *pods × 4*. Keep that under about 60% of ClickHouse's
`max_concurrent_queries`, so reads and background merges still get query
slots. The chart's own ClickHouse allows 10000 queries at once; a ClickHouse of
your own that allows 100 fits about 15 such pods at the defaults. Past that,
lower `telemetryFanInMaxConcurrentInserts` as you add pods, or turn on the
telemetry writer tier.

With the writer tier on, the `worker` and `app` pods send their batches to it
instead of inserting them, and ClickHouse sees
`telemetryWriter.replicaCount × telemetryWriter.telemetryFanInMaxConcurrentInserts`
inserts at once (2 × 4 by default) however many workers run, so the workers can
autoscale without that limit. Size the tier to ClickHouse with the same 60%
rule, and never scale it on queue depth: when it is full it answers 429, the
workers back off and retry, and the backlog waits in the queue, where the
worker's KEDA scaler, not ClickHouse, takes it. The tier has two autoscalers of
its own, both off by default and both capped by `maxReplicas`, so keep
`maxReplicas × telemetryFanInMaxConcurrentInserts` inside the same budget:

- `telemetryWriter.autoscaling`, a plain CPU and memory HorizontalPodAutoscaler.
  It needs `telemetryWriter.resources.requests`.
- `telemetryWriter.keda`, which scales on how often the whole tier answers 429.
  Steady 429s while ClickHouse is healthy mean the tier is too small. The rate
  is served at `/metrics/telemetry-writer-shed-rate`.

Also:

- **Batches:** a pod sends what has arrived once ClickHouse has answered its last
  inserts, so batches grow with the load, and a longer
  `worker.telemetryFanInMaxWaitMs` does not make them larger.
  `worker.telemetryFanInMaxBatchRows` sets the most rows a batch holds, paired
  with `worker.telemetryFanInMaxBatchBytes` (32 MiB) and
  `worker.telemetryFanInMaxPendingBytes` (128 MiB) to bound batch and buffer
  memory under wide rows. With very large rows, such as log bodies
  of several KB, lower `telemetryFanInMaxBatchRows` or
  `telemetryFanInMaxBatchBytes`, so a batch sent to the writer tier stays well
  under its 50 MB request limit. The same keys exist under `app:` and
  `telemetryWriter:`.
- **Writer memory:** `telemetryWriter.maxInflightRequests` bounds a writer
  pod's memory. Raise the pod's resources together with it.
- **ClickHouse pools:** `worker.clickhouseMaxOpenConnections` and
  `worker.clickhouseIngestMaxOpenConnections` set each pod's ClickHouse
  connections. The same keys exist under `app:` for installs that ingest on the
  `app` pods.
- **Durability:** ClickHouse acknowledges a telemetry insert once it has
  written the insert's buffer to disk, so an acknowledged batch is stored, and
  a write ClickHouse refuses is retried rather than lost. Each insert in flight
  holds a ClickHouse query slot until its buffer is written, about a second.
  Every other analytics row OneUptime creates (audit log entries, incident and
  alert metrics, API creates) is acknowledged the same way, waiting up to
  about 200 ms for its buffer. `telemetryWaitForAsyncInsert: false` acknowledges
  inserts as soon as they are buffered instead: a write that fails then, or a
  ClickHouse crash before it, loses that buffer. The chart shipped `false`
  before OneUptime 18.1.0, so a values file copied from it then may still hold
  it; OneUptime Health warns while it does.

## Telemetry's write-ahead log

Every pod that takes telemetry (`app`, `ingest`, `worker`, `criticalWorker` and
`telemetryWriter`) writes it to a log on a disk before it answers, and deletes
it there once ClickHouse has stored it. So it loses none while ClickHouse is
away, and a pod that stops then hands what its log still holds to another.

By default the log lies on a volume on the node's disk (`telemetryWal.volume: disk`), so a container that restarts goes on with its log. It is written all the time. On a small or slow disk that can hold up everything else on the node, the kubelet and other pods' probes among it. `telemetryWal` chooses where each of these pods keeps its log:

| `telemetryWal.volume` | Where the log lies | What to know |
|---|---|---|
| `disk` | On a volume on the node's disk (`emptyDir`), for as long as the pod lives. | Default. A container that restarts goes on with its log. The node's disk is written as before. |
| `""` | In the pod's `/tmp`, on its node's disk. | As `disk`, without a size of its own. |
| `memory` | On a volume in the node's memory (`emptyDir` with `medium: Memory`). | The log writes to no disk. What it holds counts towards the pod's memory limit, which has to be at least 1Gi above `telemetryWal.size`. |
| `claim` | On a volume of `telemetryWal.storageClass` for each pod, made with the pod and deleted with it. | For a faster class than the nodes' own disks. A new pod waits for its volume. Needs Kubernetes 1.23 or later. |

| Parameter | Description | Default |
|---|---|---|
| `telemetryWal.volume` | `disk`, `memory`, `claim` or `""`, as above. | `disk` |
| `telemetryWal.size` | The size of each pod's volume. The log takes up to four times the service's `telemetryFanInMaxPendingBytes`, 512 MiB by default, and 96 MiB beside it. The chart refuses a volume it does not fit in. | `1Gi` |
| `telemetryWal.storageClass` | The StorageClass of a claim. Empty: `global.storageClass`, or the cluster's default. `-`: none. | `""` |

For example, on a class with SSDs:

```yaml
telemetryWal:
  volume: claim
  size: 10Gi
  storageClass: premium-rwo
```

- Many clouds allow a volume more writes a second the larger it is, so a claim
  can need more than the log takes.
- With `claim`, the pods get `fsGroup: 1000`, the group of OneUptime's image, so
  that it can write to a new volume. An `fsGroup` in their
  `podSecurityContext` takes its place, and with `platform.preset: openshift`
  OpenShift gives the pod one.
- With `disk` or `memory`, `kubectl drain` needs `--delete-emptydir-data` for a
  node with such a pod, as it does for the ingress gateway's. With `disk`, the
  cluster autoscaler keeps such a node unless it runs with
  `--skip-nodes-with-local-storage=false`.
- For a volume of another kind, leave `telemetryWal.volume` empty, mount yours
  with `extraVolumes` and `extraVolumeMounts`, and name its directory as
  `TELEMETRY_WAL_DIR` in `extraEnv`: see
  [Extra environment variables and volumes](#extra-environment-variables-and-volumes).

Two pods of a service on one node write to its disk twice as much.
`deployment.spreadReplicasAcrossNodes`, on by default, keeps them on different
nodes where it can: see
[Spreading replicas across nodes](#spreading-replicas-across-nodes).

## Session replay

Session replay records what end users do on the pages and apps a project sets
it up on. It is off until you turn it on, as on Docker Compose: recordings are
the largest table OneUptime writes, so size ClickHouse's disk and
`sessionReplay.maxBytesPerProjectPerDay` first. Then set:

```yaml
sessionReplay:
  enabledByDefault: true
```

Every pod of OneUptime's server gets the same values: the `app` pods that
answer the recorders, the `ingest` pods that take their uploads, and the
`worker` and `telemetryWriter` pods that store them. An `extraEnv` entry of the
same name still wins, as [Extra environment variables and volumes](#extra-environment-variables-and-volumes)
says. See [Session Replay](https://oneuptime.com/docs/telemetry/session-replay#self-hosted-notes)
for what each setting does.

| Parameter                                    | Description                                                                                          | Default |
|----------------------------------------------|------------------------------------------------------------------------------------------------------|---------|
| `sessionReplay.enabledByDefault`             | Offer session replay on this server. Off, every recorder is told to stop, whatever a project's own settings say (`SESSION_REPLAY_ENABLED_BY_DEFAULT`). | `false` |
| `sessionReplay.ingestEnabled`                | `false` refuses every recording from every project at once, without changing a project's settings (`SESSION_REPLAY_INGEST_ENABLED`). | `true` |
| `sessionReplay.maxBytesPerProjectPerDay`     | Bytes of recordings one project may upload in a day. Past it, its recorders are told to stop until the next day. | `1073741824` (1 GiB) |
| `sessionReplay.maxChunksPerProjectPerMinute` | Chunks one project may upload in a minute. Past it, uploads are answered `429` with a `Retry-After`. | `20000` |
| `sessionReplay.debug`                        | Make every recorder this server serves print its decisions to the browser console. Turn it on, collect one reload, and turn it off. | `false` |
| `sessionReplay.trustedGeoHeader`             | The one request header, lowercased, whose country is recorded with a session, such as `cf-ipcountry` behind Cloudflare. Name it only when your edge always writes it itself. | `""` (no country) |

OneUptime stores each session replay chunk while it answers the upload, so
`sessionReplay.inlineStagingMaxBytes`, `sessionReplay.workerConcurrency` and
the fan-in writer's `telemetryFanInMaxBatchRowsSessionReplay` set nothing any
more: the chart's notes and OneUptime Health name each one your values still
set to a value of your own.

## Private network access

Two instance-wide gates decide whether outbound requests a project member
configures may reach private ranges (RFC-1918, CGNAT, IPv6 unique-local).
Loopback, link-local and the cloud metadata endpoint stay blocked under both.
They point in opposite directions: webhooks are refused private targets unless
you open them, while data sources, LLM providers, SMTP, OAuth token URLs, OIDC
discovery and runbook HTTP steps are allowed them unless you close them. Probe
monitors have their own per-probe switch, `probes.<key>.allowPrivateNetworkMonitors`
(see [Probes](#probes)). See
[Private Network Access](https://oneuptime.com/docs/self-hosted/private-network-access)
for the full picture.

| Parameter                                 | Description                                                                                                                         | Default |
|-------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------|---------|
| `webhooks.allowPrivateNetwork`            | Let workflows, project webhooks, on-call user webhooks and the status page webhook subscribers your team adds reach private ranges. Subscribers who sign up on a status page are never covered.   | `false` |
| `webhooks.privateNetworkAllowlist`        | Comma-separated hosts, wildcards, IPs and CIDRs webhooks may reach regardless of range. Never list `169.254.169.254`.                | `""`    |
| `outboundConnections.blockPrivateNetwork` | Refuse private ranges for everything that is not a webhook, too (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`). Always on when `billing.enabled` is `true`. With it on, a refused host name, webhooks included, is reported without saying what it resolved to. | `false` |

## Behind an outbound proxy

When the cluster reaches the internet only through a proxy, name it once:

```yaml
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128
  noProxy: .corp.example,10.0.0.0/8
```

The chart then sets `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` on every pod
that runs OneUptime's code: the app, worker, critical worker, telemetry writer,
ingest, nginx, home, the test server, the migrate Job, the `ENCRYPTION_SECRET`
rotation Job, the e2e cron, the global Runner and the probes. Email and SMS
providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt
are reached through the proxy; so is the webhook the e2e cron calls when its
tests fail (`cronJobs.e2e.failedWebhookUrl`).

OneUptime's own services are always reached directly, whatever `NO_PROXY`
says. `NO_PROXY` is `noProxy`, then `localhost`, `127.0.0.1`, `::1`, `.svc`
and `.<global.clusterDomain>` (`.cluster.local` unless you set it). The other
programs in the pods read it too, such as the browser of a probe's synthetic
monitors.

| Parameter                  | Description | Default |
|----------------------------|-------------|---------|
| `outboundProxy.httpsProxy` | The proxy for `https://` requests, which are nearly all of them. A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. | `""` |
| `outboundProxy.httpProxy`  | The proxy for `http://` requests. Most proxies take both: set both to the same URL. | `""` |
| `outboundProxy.noProxy`    | More hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. Used only with `httpsProxy` or `httpProxy`. | `""` |

- A probe that sets any of `probes.<key>.proxy` keeps its own settings and
  takes none of these.
- A variable you set in `extraEnv`, a service's own `extraEnv` or
  `globalRunner.extraEnv` wins over the one the chart sets. An install that
  sets the proxy there keeps working as before.
- Each node's container runtime pulls the images, through a proxy of its own.
  Set it on the nodes, or mirror the images to a registry the nodes reach
  (`global.imageRegistry`).

A password in `httpsProxy` is in the pods' specs, which anyone who can read
the Deployments sees. To keep it in a Secret, set `HTTPS_PROXY` and
`HTTP_PROXY` from the Secret in `extraEnv` and `globalRunner.extraEnv`. Leave
`httpsProxy` and `httpProxy` as the proxy's URL without the password, so the
chart still sets `NO_PROXY`:

```bash
kubectl create secret generic oneuptime-outbound-proxy \
  --namespace oneuptime \
  --from-literal=url='http://user:p%40ss@proxy.corp.example:3128'
```

```yaml
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128

extraEnv:
  - name: HTTPS_PROXY
    valueFrom:
      secretKeyRef:
        name: oneuptime-outbound-proxy
        key: url
  - name: HTTP_PROXY
    valueFrom:
      secretKeyRef:
        name: oneuptime-outbound-proxy
        key: url

globalRunner:
  extraEnv:
    - name: HTTPS_PROXY
      valueFrom:
        secretKeyRef:
          name: oneuptime-outbound-proxy
          key: url
    - name: HTTP_PROXY
      valueFrom:
        secretKeyRef:
          name: oneuptime-outbound-proxy
          key: url
```

To see what the server uses, open the Support Bundle in the Admin Dashboard.
Its `outboundProxy` names the proxy by host and port, never its user name or
password, and lists the hosts reached directly whatever `NO_PROXY` says. See
[Private Network Access](https://oneuptime.com/docs/self-hosted/private-network-access#behind-an-outbound-proxy)
for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose
certificate your own certificate authority signed is refused until OneUptime
trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site
you monitor, or a proxy that inspects TLS. Give the authority's certificate,
in PEM form, in one of three places:

| Parameter                               | Description | Default |
|-----------------------------------------|-------------|---------|
| `ssl.trustedCaBundle.pem`               | The certificates themselves, one after another, each starting with `-----BEGIN CERTIFICATE-----`. The chart keeps them in a ConfigMap of its own, named after what they hold, so a change rolls the pods. | `""` |
| `ssl.trustedCaBundle.existingConfigMap` | A ConfigMap of yours, in the release's namespace, that holds them under `key`. | `""` |
| `ssl.trustedCaBundle.existingSecret`    | A Secret of yours, in the release's namespace, that holds them under `key`. | `""` |
| `ssl.trustedCaBundle.key`               | The key of `existingConfigMap` or `existingSecret` that holds them. | `ca.crt` |

With a ConfigMap of your own:

```bash
kubectl create configmap corp-ca -n oneuptime --from-file=ca.crt=/path/to/corp-root-ca.pem
```

```yaml
ssl:
  trustedCaBundle:
    existingConfigMap: corp-ca
```

Or with the certificates in your values file:

```yaml
ssl:
  trustedCaBundle:
    pem: |
      -----BEGIN CERTIFICATE-----
      MIIBwTCCAWegAwIBAgIUFbL3Y06ZSMRxTw9OQYiR/eZwKSowCgYIKoZIzj0EAwIw
      ...
      -----END CERTIFICATE-----
```

Then run `helm upgrade`. The chart mounts the certificates, read-only, in
every pod that runs OneUptime's code: the app, worker, telemetry writer,
ingest, nginx, home, the test server, the migrate Job, the
`ENCRYPTION_SECRET` rotation Job, the e2e cron, the global Runner and the
probes. It points `NODE_EXTRA_CA_CERTS` at them, which the Rust and the
Node.js services alike read (#14233), so each pod trusts your
certificate authorities besides the public ones: for email, single sign-on,
webhooks, AI providers, Let's Encrypt or your own ACME server (see
[Order certificates from another ACME server, or over DNS](#order-certificates-from-another-acme-server-or-over-dns)),
and every monitor. As they start, the probes also give them to the browsers
of synthetic monitors.

- `helm install` and `helm upgrade` refuse more than one of the three places,
  a `pem` with no certificate in it, and a `pem` that holds a private key,
  which every pod would get.
- Pods read a ConfigMap or Secret of yours as they start. After you change
  what it holds, restart them (this restarts every Deployment in the
  namespace):

  ```bash
  kubectl rollout restart deployment -n oneuptime
  ```

- A ConfigMap or Secret that is not there leaves OneUptime up, trusting the
  public certificate authorities only. **OneUptime Health** in the Admin
  Dashboard then says it could not read the file of certificate authorities
  it was given.
- `NODE_EXTRA_CA_CERTS` in `extraEnv`, a service's own `extraEnv` or
  `globalRunner.extraEnv` wins over the one the chart sets, and so does a
  volume of the same name or a mount at the same path. An install that
  trusted its certificate authority through those lists keeps working: see
  [Example: trust an internal CA](#example-trust-an-internal-ca).
- `TWILIO_CA_BUNDLE`, when you set it in `extraEnv`, names the only
  certificate authorities that OneUptime's requests to Twilio trust: not the
  public ones, and not yours. Leave it unset, and those requests trust both.
- A probe whose container runs as a user other than root, or with a read-only
  root file system, cannot give the certificates to its browsers. Its log
  says so, and its other monitors still trust them.

`ssl.skipVerification: true` turns every certificate check off instead.
Anyone on the network between OneUptime and a server can then read and change
what OneUptime sends, passwords and keys included, and `helm install` and
`helm upgrade` warn about it. Once `ssl.trustedCaBundle` holds your
certificate authority, set `ssl.skipVerification` to `false`.

**OneUptime Health** warns 30 days before one of your certificate authorities
expires, and says when one has expired. The Support Bundle lists them in
`trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each
one, never the certificates themselves.

## Update check

Once a day the worker asks GitHub which OneUptime version is the latest
release, and which security advisories OneUptime published. Master admins are
shown an "Update available" pill in the footer when a newer release is out, and
a red "Security update" pill and a notice on the Admin Dashboard when a
published advisory affects the version you run; master admins and the Admin
Notification Email are emailed once about each such advisory. Nothing about
your installation is sent, not even the version you run — GitHub sees your
public IP and a `User-Agent` naming OneUptime. An installation with no route to
`api.github.com` does not need to change anything: the request fails, is
logged at debug level, the last answer is kept, and nothing new is shown. See
[Update and Security Checks](https://oneuptime.com/docs/self-hosted/update-checks).

| Parameter                           | Description                                                                                                                                                                                  | Default |
|-------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|---------|
| `updateCheck.disabled`              | Set to `true` to make no outbound call at all.                                                                                                                                                | `false` |
| `updateCheck.url`                   | Point the release check at an internal mirror. Must answer with GitHub's release shape (`tag_name`, `html_url`, `published_at`).                                                             | `""` (GitHub) |
| `updateCheck.securityAdvisoriesUrl` | Point the security advisory check at an internal mirror. Must answer with GitHub's repository security advisory shape (`ghsa_id`, `summary`, `severity`, `html_url`, `published_at`, `vulnerabilities`). | `""` (GitHub) |
| `updateCheck.channel`               | The release channel the check offers releases of: `release` (every release) or `stable` (the newest release that has been out a week with no fix release). Set `stable` when you upgrade to the chart of the newest stable release: see [Release channels](https://oneuptime.com/docs/installation/upgrading#release-channels). | `""` (the one `image.tag` names) |

## Daily check-in

Once a day the worker tells `oneuptime.com` the installation's URL and the
OneUptime version it runs, so OneUptime knows which installations still run a
release with a security issue and can reach the admins who registered them.
Nothing about your users, projects or monitoring data is sent. An installation
with no route to `oneuptime.com` does not need to change anything: the request
fails and is logged.

| Parameter                  | Description                                    | Default |
|----------------------------|------------------------------------------------|---------|
| `instanceCheckIn.disabled` | Set to `true` to make no call at all.          | `false` |

## Heartbeat

Every minute, while PostgreSQL, ClickHouse and Valkey answer and a server takes
the background jobs, the worker sends a POST of the OneUptime version to
`selfMonitoring.heartbeatUrl`: the URL of an Incoming Request monitor on
OneUptime Cloud or another OneUptime, or of any service that alerts when the
requests stop. When OneUptime, its databases or its workers stop, so do the
requests, and someone outside is told. See
[Watch OneUptime from outside](https://oneuptime.com/docs/installation/kubernetes#watch-oneuptime-from-outside).

| Parameter                            | Description                                             | Default |
|--------------------------------------|---------------------------------------------------------|---------|
| `selfMonitoring.heartbeatUrl`        | The URL to call. Leave it empty to make no call at all. A monitor's URL holds its secret key, so it is kept in the Secret `<release>-integrations`. | `""`    |
| `selfMonitoring.heartbeatSecret`     | The secret the monitor asks for, if it asks for one, as a OneUptime project that requires a secret on every request does. Each request carries it, as `Authorization: Bearer`; when the URL answers with a redirect to another address, that address is not sent it. Kept in the Secret `<release>-integrations`. | `""`    |
| `selfMonitoring.existingSecret.name` | A Secret of yours that holds both instead: the URL under `existingSecret.heartbeatUrlKey` (empty: `heartbeatUrl`), and the secret, if the monitor asks for one, under `existingSecret.heartbeatSecretKey` (empty: `heartbeatSecret`). Takes the place of `heartbeatUrl` and `heartbeatSecret`. See [Integration credentials](#integration-credentials). | `""`    |

## Scheduled doctor

Every 15 minutes a CronJob checks the cluster as the diagnostic script does -
pods that crash, wait for a node, cannot pull their image or never get ready,
an upgrade whose rollout or migrate Job stalled, pods of one image on
different builds, volume claims that never bound, autoscalers at their limit -
and tells OneUptime Health, which lists what it found under "Seen from the
cluster" and tells master admins of a new finding to fix. Its Role reads the
pods, events, Jobs, Deployments, ReplicaSets, PersistentVolumeClaims and
HorizontalPodAutoscalers of the release's namespace: no Secret, no `exec`, no
pod log. So `helm install` and `helm upgrade` make a Role and a RoleBinding:
where whoever runs them may not, set `doctor.schedule.enabled` to `false`. See
[The scheduled doctor](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/troubleshooting.md#the-scheduled-doctor).

| Parameter                      | Description                                                                                                                        | Default |
|--------------------------------|------------------------------------------------------------------------------------------------------------------------------------|---------|
| `doctor.schedule.enabled`      | Set to `false` to run no CronJob, and make no Role or ServiceAccount for it.                                                       | `true`  |
| `doctor.schedule.everyMinutes` | How often it runs: `5`, `10`, `15`, `30` or `60`. OneUptime Health says so when no report has come for twice that.                 | `15`    |
| `doctor.schedule.resources`    | Its pod's resources. Empty: requests 50m CPU and 128Mi memory, a 512Mi memory limit, and under a `scale` profile a 500m CPU limit. | `{}`    |

## Trusted proxies

`X-Forwarded-For` is a list, and each proxy appends the address it accepted the
connection from — so a caller can put whatever they like at the *front* of it.
Only the entries written by a proxy you run mean anything, and those are at the
*end*. `trustedProxyHops` says how far in from that end the real client sits,
and it is what decides which address status page and public dashboard IP
allowlists — and IP rate limits — actually check.

Left empty, the chart sets it. `1` for a stock install: the chart's own nginx
gateway is the only thing that touches the header, and the `LoadBalancer`
Service in front of it is L4 and does not. Whether the address the gateway
writes is the visitor's own is up to that Service: see
[Visitor addresses](#visitor-addresses). With `ingress.enabled`, what your
controller's class needs: see
[Use your own ingress controller](#use-your-own-ingress-controller). With
`gatewayApi.enabled`, `2`: see [Use Gateway API](#use-gateway-api).

**Set it if you put your own HTTP proxy in front.** A CDN or WAF that appends
to `X-Forwarded-For` — Cloudflare, an AWS ALB, an ingress-nginx of your own —
makes this `2`, and each further appending proxy adds one.

Getting it wrong is visible in both directions. Set it too low and every
visitor is attributed to your own proxy, so allowlists match nobody. Set it too
high and you read an entry the caller writes, so a visitor can name any address
they like and the allowlist stops meaning anything.

Note that the allowlists assume the app is reachable only *through* those
proxies. Keep the app Service internal; a caller who can open a connection to
it directly is the peer, and no header setting compensates for that. With a
proxy of your own in front (`trustedProxyHops: 2`), keep the gateway's Service
internal as well (`nginx.service.type: ClusterIP`): a visitor who reaches the
gateway around your proxy writes the entry OneUptime would read.

IP rate limits count each client address, and for an IPv6 client its whole
`/64` as well, with room for ten addresses: one host can send from every
address of its `/64`, and an office or a hosting provider can put many people
or servers in one. Both are read from the address `trustedProxyHops` picks.

| Parameter          | Description                                                                                          | Default |
|--------------------|------------------------------------------------------------------------------------------------------|---------|
| `trustedProxyHops` | Number of appending reverse proxies you run in front of OneUptime. `0` ignores `X-Forwarded-For` entirely and uses the connecting address. Empty: `1`, or what `ingress.className` needs with `ingress.enabled` or `exposure: ingress`, or `2` with `gatewayApi.enabled` or `exposure: gateway`. | `nil` |

## Locations in security emails

Security emails - a password reset, a changed password, wrong two factor
codes, a backup code used - tell the account's owner when the request came,
from which IP address and on which device and browser, so they can tell their
own request from somebody else's. They can also say roughly where it came from
("Berlin, Germany"), but only from your CDN or load balancer: OneUptime has no
IP location database of its own. Name the request headers it writes the
visitor's country, region and city into, and the emails show them.

Name only headers a proxy in front of OneUptime always writes itself,
replacing whatever the visitor sent. Any other header is the visitor's own
writing: whoever asks for someone's password reset could choose the place
their email shows. With no header named, the emails show no location.

| CDN | `country` | `region` | `city` |
|-----|-----------|----------|--------|
| Cloudflare, with *Add visitor location headers* turned on in its Managed Transforms | `cf-ipcountry` | `cf-region` | `cf-ipcity` |
| Amazon CloudFront, with the headers forwarded to the origin | `cloudfront-viewer-country` | `cloudfront-viewer-country-region-name` | `cloudfront-viewer-city` |
| Vercel | `x-vercel-ip-country` | `x-vercel-ip-country-region` | `x-vercel-ip-city` |

```yaml
trustedGeoHeaders:
  country: cf-ipcountry
  region: cf-region
  city: cf-ipcity
```

| Parameter                   | Description                                                            | Default |
|-----------------------------|------------------------------------------------------------------------|---------|
| `trustedGeoHeaders.country` | Request header your CDN writes the visitor's country into, as a two-letter code or a name. | `""` |
| `trustedGeoHeaders.region`  | Request header your CDN writes the visitor's region or state into.    | `""` |
| `trustedGeoHeaders.city`    | Request header your CDN writes the visitor's city into.                | `""` |

## Visitor addresses

OneUptime counts each visitor by the address its gateway accepted the
connection from: the sign-in limits, the other limits per address, and the IP
allowlists of status pages and dashboards all read it. With the chart's
gateway behind a `LoadBalancer` or `NodePort` Service, Kubernetes decides
whether that address is the visitor's own:

| `nginx.service.externalTrafficPolicy` | What OneUptime sees |
|---------------------------------------|---------------------|
| empty (the default), or `Cluster` | The address of the node a visitor came through. kube-proxy hands the gateway every visitor from it, so everyone who comes through one node is one visitor to OneUptime: one person's failed sign-ins can lock out the others. |
| `Local` | Each visitor's own address, when your load balancer passes it through. |

While the value is empty, `helm install` and `helm upgrade` say so. Set it to
`Cluster` to keep Kubernetes' default and stop the note.

**Load balancers that pass the visitor's address through** - MetalLB, and the
network load balancers of Google Cloud, Azure and AWS (a Network Load
Balancer) - keep it with `Local`:

```yaml
nginx:
  service:
    externalTrafficPolicy: Local
```

Under `Local`, Kubernetes sends visitors only to nodes that run a gateway pod,
and gives the Service a `healthCheckNodePort` that tells the load balancer
which nodes those are. When you switch a live install, a node without a gateway
pod refuses visitors until the load balancer's health check catches up, from
seconds to about a minute depending on its interval, so switch at a quiet time.
Spreading the gateway's replicas across nodes
(`nginx.topologySpreadConstraints`) keeps more nodes serving.

**Load balancers that end the connection themselves** - an AWS Classic Load
Balancer, and the load balancers of DigitalOcean, Hetzner and Linode, among
others - show the gateway their own address whatever the policy. Most of them
can send the PROXY protocol, which names the visitor at the start of each
connection, and the gateway reads it with `nginx.proxyProtocol.enabled`: see
[Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol).
An ingress controller of your own in front works too, through the chart's
Ingress, which makes the gateway's Service internal and sets
`trustedProxyHops`: see [Use your own ingress controller](#use-your-own-ingress-controller).

Do not raise `trustedProxyHops` to make up for a shared address: past the
proxies a visitor really passes through, it reads an entry the visitor writes.

The Admin Dashboard's **OneUptime Health** page says when several people sign
in from one private network address, which is what a hidden visitor address
looks like.

### Behind a load balancer that sends the PROXY protocol

`nginx.proxyProtocol.enabled: true` has the gateway take only connections that
open with the PROXY protocol on its Service's ports (`nginx.ports.http`,
`nginx.ports.https` and `nginx.ports.otlpGrpc`), and drop any other. Its
readiness and liveness probes are not affected. For a connection from one of
`nginx.proxyProtocol.trustedAddresses`, the visitor the load balancer names is
the visitor OneUptime counts. Turn the PROXY protocol on at the load balancer,
with your cloud's annotation on the gateway's Service, in the same
`helm upgrade`:

| Load balancer | `nginx.service.annotations` |
|---------------|-----------------------------|
| DigitalOcean | `service.beta.kubernetes.io/do-loadbalancer-enable-proxy-protocol: "true"` |
| Hetzner Cloud | `load-balancer.hetzner.cloud/uses-proxyprotocol: "true"` |
| Linode | `service.beta.kubernetes.io/linode-loadbalancer-default-proxy-protocol: v2` |
| AWS Classic Load Balancer | `service.beta.kubernetes.io/aws-load-balancer-proxy-protocol: "*"` |

```yaml
nginx:
  service:
    annotations:
      service.beta.kubernetes.io/do-loadbalancer-enable-proxy-protocol: "true"
  proxyProtocol:
    enabled: true
    trustedAddresses:
      - 10.0.0.0/8
```

`trustedAddresses` are the addresses connections reach the gateway's pods from:
under `externalTrafficPolicy: Cluster` your nodes' addresses, so name your
cluster's private network; under `Local`, the load balancer's own. Let nothing
but the load balancer reach the gateway's node ports, with your cloud's
firewall: whoever reaches them can name any address as theirs.

Pods that call OneUptime at the load balancer's address can be sent straight to
the gateway by Kubernetes, without the load balancer and so without the PROXY
protocol, and are refused. Give the load balancer a host name and Kubernetes
sends them through it: DigitalOcean's
`service.beta.kubernetes.io/do-loadbalancer-hostname`, Hetzner's
`load-balancer.hetzner.cloud/hostname`.

Keep `trustedProxyHops` as it is: a load balancer that sends the PROXY protocol
adds no `X-Forwarded-For`. `helm test` asks the gateway over the PROXY protocol
too.

### Accept host only through your CDN

When a CDN such as Cloudflare proxies `host`, the gateway's own address is still
public, and whoever connects to it and names `host` reaches the dashboard, the
API and the sign-in pages without the CDN: without its firewall rules, bot
checks and rate limits. `nginx.trustedEdge.enabled: true` has the gateway answer
`host`, and its `localhost` and `ingress` names, with `403` to every connection
but those from the CDN's addresses and from the private networks the cluster's
own pods, probes and `helm test` call from: `10.0.0.0/8`, `172.16.0.0/12`,
`192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`, link-local and loopback. Status
pages and dashboards on custom domains, whose names point at the gateway
directly, keep taking every connection, and so does OTLP over gRPC on
`nginx.ports.otlpGrpc`.

```yaml
nginx:
  trustedEdge:
    enabled: true
```

`nginx.trustedEdge.addresses` holds Cloudflare's published ranges
(<https://www.cloudflare.com/ips/>) as of the chart's release. Cloudflare adds
ranges from time to time, and a connection from a range the list does not hold
yet gets `403`: compare the list with that page when you upgrade, and add a new
range ahead of the chart with `extraAddresses`, which go beside `addresses`:

```yaml
nginx:
  trustedEdge:
    enabled: true
    extraAddresses:
      - 192.0.2.0/24
```

For another CDN, set `addresses` to its ranges. The chart refuses the setting
with no address at all, and an entry that is not an IP address or CIDR range,
such as a host name or an address with a port.

The gateway decides by the address each connection reaches it from, never by a
header such as `CF-Connecting-IP` or `X-Forwarded-For`, which anyone can write.
So it has to see that address:

- under `nginx.service.externalTrafficPolicy: Local`, behind a load balancer
  that passes the address through (see [Visitor addresses](#visitor-addresses));
- or with `nginx.proxyProtocol.enabled`, by the address the load balancer names
  in the PROXY protocol (see
  [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

Under `Cluster`, Kubernetes' default, every connection reaches the gateway from
a node's private address, which the gateway lets in: `helm install`,
`helm upgrade` and OneUptime Health say so. Behind an ingress controller or a
Gateway of yours (`ingress.enabled`, `gatewayApi.enabled`) every connection
comes from the controller, inside the cluster, so the chart refuses the setting
there: accept `host` only from your CDN's addresses at the controller instead.

A list of addresses tells the CDN apart from everyone else, but not one of the
CDN's customers from another: someone who sends requests for `host` to the
gateway's address through an account of their own at the same CDN connects
from its addresses too, past your rules there. Cloudflare's Authenticated
Origin Pulls closes that gap: Cloudflare shows a client certificate on each
connection, which the gateway would then require, one of your own zone's
rather than the one Cloudflare shares among all its customers. The chart does
not set that up.

## HTTPS

Set `httpProtocol: https` once people reach OneUptime over HTTPS, whether TLS
ends at the chart's nginx (`ssl.provision: true`) or at a proxy, load balancer
or CDN in front of it. `tls: letsEncrypt` or `tls: external` sets it for you
(see [Exposure and TLS](#exposure-and-tls)), and so does your own certificate
in `ssl.certificate.existingSecret` (see
[Use your own certificate](#use-your-own-certificate)). Besides building
`https://` links, OneUptime then:

- keeps sign-in cookies on HTTPS (`Secure`), so a browser never sends a
  session over plain HTTP;
- sends `Strict-Transport-Security: max-age=31536000` for `host`, so a browser
  that has been there reaches that name over HTTPS only, on every port, for a
  year. Status pages and dashboards on custom domains never get this header,
  and neither does a `host` that is `localhost` (or a name under it) or an IP
  address.

Cookies are also `Secure` whenever a visitor's own connection is HTTPS, on any
domain: the chart's nginx tells the app so when it ends TLS itself, or when the
proxy in front of it sends `X-Forwarded-Proto: https`. Make sure yours does, or
the sign-in cookies of status pages and dashboards on custom domains it serves
are not kept on HTTPS. A plain-HTTP install (`httpProtocol: http`, no TLS in
front) sets its cookies as before, so people can still sign in.

To change how long browsers keep to HTTPS, set `HSTS_MAX_AGE_SECONDS` through
`extraEnv`. `0` makes browsers forget the rule at their next HTTPS visit: set it
a while before `host` has to answer over plain HTTP again.

```yaml
extraEnv:
  - name: HSTS_MAX_AGE_SECONDS
    value: "0"
```

## Use your own certificate

The chart's gateway serves `host` over HTTPS with a certificate you already
have: one your own certificate authority issued, a wildcard certificate, or one
you bought. No proxy goes in front of it, and nothing is ordered from Let's
Encrypt for `host`.

| Parameter                         | Description | Default |
|-----------------------------------|-------------|---------|
| `ssl.certificate.existingSecret`  | A `kubernetes.io/tls` Secret of yours, in the release's namespace, with the certificate for `host`, followed by its chain, as `tls.crt` and its private key as `tls.key`. | `""` |

Make the Secret from the certificate and its key, each in PEM form, the key
without a passphrase:

```bash
kubectl create secret tls oneuptime-tls -n oneuptime \
  --cert=fullchain.pem --key=privkey.pem
```

and name it in your values:

```yaml
host: oneuptime.example.com
ssl:
  certificate:
    existingSecret: oneuptime-tls
```

The gateway mounts the Secret and serves `host` with it on `nginx.ports.https`.
`httpProtocol` is then `https`, and OneUptime orders no certificate for `host`.
Leave `tls` empty and `ssl.provision` off: the chart refuses either beside the
Secret, and says which to remove. It also refuses the Secret where nobody would
reach the certificate: with `nginx.enabled: false`, or behind an ingress
controller or a Gateway that reaches the gateway through an internal Service.
Give the certificate to your ingress controller (`ingress.tls`) or Gateway
there instead.

The certificate has to cover `host`: its name, or a wildcard such as
`*.example.com`. The gateway checks the pair before it serves it: the key is
the certificate's, the certificate covers `host`, is valid now, and comes
before its chain. It serves no pair that fails a check: `host` keeps the
certificate it had, or the gateway's temporary one, which browsers refuse, and
the gateway's log says why every minute until it is fixed. So does
[`diagnose.sh`](troubleshooting.md). `helm install` and `helm upgrade` say
when the Secret is not there, or holds no certificate or key in PEM form. The
volume is optional, so the gateway starts without the Secret too, and serves
your certificate once the Secret is there.

To renew the certificate, replace what the Secret holds:

```bash
kubectl create secret tls oneuptime-tls -n oneuptime \
  --cert=fullchain.pem --key=privkey.pem \
  --dry-run=client -o yaml | kubectl apply -f -
```

The kubelet updates the gateway's copy of the Secret, usually within a minute
or two, and the gateway serves the new certificate within a minute after
that, with no restart or `helm upgrade`. A Secret that cert-manager keeps
renewed works the same way: name the Secret of its `Certificate`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the
certificate people get at `host` expires, and emails the server admins.
Status pages and dashboards on custom domains keep certificates of their own:
free ones with `letsEncrypt.enabled: true`, or one you upload for each domain.

## Order certificates from another ACME server, or over DNS

OneUptime orders `host`'s certificate (`ssl.provision: true`) and the custom
domains' (`letsEncrypt.enabled: true`) from Let's Encrypt, which checks each
name by connecting to it on port 80 from the internet. `ssl.acme` changes
both:

- **Another ACME server.** Order from a certificate authority of your own
  that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory
  Certificate Services, which an install without internet access can reach;
  or from a public one that asks for an external account binding, such as
  ZeroSSL or Sectigo.
- **`host`'s name over DNS (DNS-01).** OneUptime proves `host`'s name with the
  TXT record `_acme-challenge.<host>`, which it adds through your DNS
  provider's API before the ACME server checks it, and removes after, so the
  internet need not reach the gateway on port 80. It does this through
  Cloudflare or Amazon Route 53. The custom domains are their owners' names,
  in zones OneUptime cannot write to: they are still checked on port 80.

| Parameter | Description | Default |
|-----------|-------------|---------|
| `ssl.acme.directoryUrl` | The directory URL of the ACME server, over HTTPS. | `""` (Let's Encrypt) |
| `ssl.acme.externalAccountBinding.keyId` | The key ID of the external account binding the ACME server asks for. | `""` |
| `ssl.acme.externalAccountBinding.hmacKey` | Its HMAC key, as the ACME server gives it. | `""` |
| `ssl.acme.dns01.provider` | `cloudflare` or `route53`. Empty: `host`'s name is checked on port 80. | `""` |
| `ssl.acme.dns01.cloudflare.apiToken` | A Cloudflare API token with **Zone > Zone > Read** and **Zone > DNS > Edit** for `host`'s zone. | `""` |
| `ssl.acme.dns01.route53.accessKeyId`, `ssl.acme.dns01.route53.secretAccessKey` | The access key of an IAM user. Empty: the pods' own AWS credentials. | `""` |
| `ssl.acme.dns01.route53.hostedZoneId` | The ID of the public hosted zone that holds `host`. Empty: the one whose name `host` ends with. | `""` |
| `ssl.acme.existingSecret.name` | A Secret of yours, in the release's namespace, that holds the HMAC key, the API token and the access key instead, under the keys `hmacKeyKey`, `apiTokenKey`, `accessKeyIdKey` and `secretAccessKeyKey` name. | `""` |

The HMAC key, the API token and the secret access key are kept in the Secret
`<release>-integrations` (see [Integration credentials](#integration-credentials)).

### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```yaml
host: oneuptime.example.internal
ssl:
  provision: true
  trustedCaBundle:
    existingConfigMap: internal-ca
  acme:
    directoryUrl: https://ca.example.internal/acme/acme/directory
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the
server's certificate: give your certificate authority's root in
`ssl.trustedCaBundle` (see
[Trust your own certificate authority](#trust-your-own-certificate-authority)).
Without it, the order fails and says so. The ACME server then checks `host`'s
name on port 80 of the gateway, or over DNS with `ssl.acme.dns01`. Browsers
trust the certificate when the devices they run on trust your certificate
authority.

For an ACME server that asks for an external account binding, give the key ID
and HMAC key it shows you, here ZeroSSL's:

```yaml
ssl:
  provision: true
  acme:
    directoryUrl: https://acme.zerossl.com/v2/DV90
    externalAccountBinding:
      keyId: "<your EAB key ID>"
      hmacKey: "<your EAB HMAC key>"
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only
when it orders from Let's Encrypt. A certificate that lives less than 90 days,
as step-ca's do (24 hours unless you change it), is renewed, and warned about
in **OneUptime Health** and by [`diagnose.sh`](troubleshooting.md), in the
same share of its life as a 90-day one: `host`'s is renewed in its last third,
8 hours before a 24-hour certificate expires.

### Prove `host`'s name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the
**Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that
holds `host`:

```yaml
host: oneuptime.example.com
ssl:
  provision: true
  acme:
    dns01:
      provider: cloudflare
      cloudflare:
        apiToken: "<your API token>"
```

With Amazon Route 53, the pods use their own AWS credentials, such as an IAM
role for their service account (IRSA, with `serviceAccount.create: true` and
its `eks.amazonaws.com/role-arn` annotation in `serviceAccount.annotations`),
EKS Pod Identity or the node's instance profile, unless you give an IAM user's
access key in `accessKeyId` and `secretAccessKey`:

```yaml
ssl:
  provision: true
  acme:
    dns01:
      provider: route53
      route53:
        # Optional: found by host's name when empty.
        hostedZoneId: Z0123456789ABCDEFGHIJ
```

The IAM user or role needs these permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime waits until Route 53 serves the record on all of its name servers
before the ACME server checks it. When an order fails, **OneUptime Health**
in the Admin Dashboard says why, as the DNS provider answered: a token or key
it does not take, a missing permission, or no zone that holds `host`. A record
OneUptime cannot remove after an order does no harm: the log names it, and you
can remove it by hand.

## SMS and calls (Twilio)

The Twilio account the server sends SMS and makes calls with, for projects that
have no Twilio account of their own, is set up in Admin Dashboard > Settings >
Call and SMS. These values set it instead, so a new cluster comes up sending:
once `twilio.accountSid` is set, the account is the one they describe, and the
Admin Dashboard shows it read-only. The chart refuses the other account values
without `twilio.accountSid`. `twilio.callVoice` is a setting of its own, read
with the account's values or without them: it sets the voice the server's calls
speak with, whoever sets the account, and the chart's schema takes only one of
OneUptime's voices. A call to someone who reads OneUptime in another language
speaks it, in a voice of that language of the same kind. So is
`twilio.letProjectsChooseCallVoice`: `true` or `false`, it is the Admin
Dashboard's Let projects choose their call voice switch, which the Admin
Dashboard then shows locked, and the schema takes nothing else. Left empty, the
switch is flipped in the Admin Dashboard. See
[Twilio Integration](https://oneuptime.com/docs/self-hosted/twilio-integration).

| Parameter                      | Description                                                                                       | Default |
|--------------------------------|---------------------------------------------------------------------------------------------------|---------|
| `twilio.accountSid`            | The Account SID (it starts with `AC`). Setting it makes OneUptime read the account's other values.  | `nil`   |
| `twilio.authToken`             | The account's auth token, kept in the Secret `<release>-integrations`, which the pods read. Or leave it empty and name a Secret in `twilio.existingSecret.name`. | `nil`   |
| `twilio.existingSecret.name`   | A Secret of your own that holds the auth token, under `twilio.existingSecret.authTokenKey`.      | `nil`   |
| `twilio.usedFor`               | `calls-and-sms` (what empty means), `sms-only` or `calls-only`.                                  | `nil`   |
| `twilio.primaryPhoneNumber`    | The number calls go out from, with its country code, quoted: `"+14155550100"`.                     | `nil`   |
| `twilio.secondaryPhoneNumbers` | More numbers, comma-separated, used for recipients in their countries.                            | `nil`   |
| `twilio.smsPhoneNumbers`       | The numbers every SMS goes out from, comma-separated. Required for `sms-only`.                    | `nil`   |
| `twilio.callVoice`             | The voice calls speak with: `Polly.Joanna-Neural`, `Polly.Matthew-Neural`, `Polly.Amy-Neural`, `Polly.Brian-Neural`, `Google.en-US-Neural2-F` or `Google.en-US-Neural2-J`. Twilio charges the account extra for them. Empty leaves the voice to the Admin Dashboard. | `nil`   |
| `twilio.letProjectsChooseCallVoice` | Whether each project chooses the voice of its own calls through this account: `true` or `false`. Twilio charges the account for each project's voice. Empty leaves the switch to the Admin Dashboard. Ignored on OneUptime Cloud. | `nil`   |

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
  callVoice: Polly.Joanna-Neural
  letProjectsChooseCallVoice: false
```

## Web push notifications

Browsers receive OneUptime's notifications through Web Push, signed with a
VAPID key pair. There is nothing to generate: with `vapid.publicKey` and
`vapid.privateKey` both empty, OneUptime makes a pair of its own on its first
start and keeps it in Postgres, the private key encrypted, across restarts and
upgrades. To use a pair of your own, set both, and keep it: browsers that
subscribed with one key pair stop receiving pushes when it changes. See
[Push Notifications](https://oneuptime.com/docs/self-hosted/push-notifications).

| Parameter                            | Description                                                                      | Default                        |
|--------------------------------------|----------------------------------------------------------------------------------|--------------------------------|
| `vapid.publicKey`                    | The public half of the key pair (`VAPID_PUBLIC_KEY`). Every browser is given it. Empty, with `vapid.privateKey` and `vapid.existingSecret` empty too: the pair OneUptime made. | `nil` |
| `vapid.privateKey`                   | The private half (`VAPID_PRIVATE_KEY`), which signs every web push. Leave it empty when you use `vapid.existingSecret`. | `nil` |
| `vapid.subject`                      | A contact address the browser push services can reach you on (`VAPID_SUBJECT`): an `https://` address, or `mailto:` and an email address. Empty means `https://` and `host`. | `""` |
| `vapid.existingSecret.name`          | Read the private key from a Secret you manage instead of `vapid.privateKey`.     | `nil`                          |
| `vapid.existingSecret.privateKeyKey` | The key of that Secret that holds the private key.                               | `privateKey`                   |

Set in `vapid.privateKey`, the key is kept in the Secret
`<release>-integrations`, which the pods read, and in no pod spec (see
[Integration credentials](#integration-credentials)). It is still in the
release's values, which Helm stores with every revision. To keep it out of
them, put the key in a Secret in the release's namespace and name that Secret
instead:

```console
kubectl create secret generic oneuptime-vapid -n oneuptime --from-literal=privateKey=<private key>
```

```yaml
vapid:
  publicKey: <public key>
  existingSecret:
    name: oneuptime-vapid
```

Every pod that is given `VAPID_PRIVATE_KEY` (app, worker, telemetry writer,
home, test server and the migrate Job; not the nginx gateway, which sends no
web push) then reads it from that Secret, and the chart writes no copy of it. Set `vapid.privateKey` or
`vapid.existingSecret.name`, not both: the chart refuses the two together and
says which to clear. The public key stays in `vapid.publicKey`.

Pods read the private key when they start: after you change it in the Secret,
restart them (`kubectl rollout restart deployment -n oneuptime` restarts every
Deployment in the namespace).

## On-call calendar feeds

People can subscribe Google Calendar, Outlook or Apple Calendar to their
on-call shifts through a secret `.ics` URL of the form
`https://<host>/api/on-call-calendar/user/<token>/shifts.ics` (schedule-wide
and project-wide feeds live under `/schedule/` and `/project/`). The token in
the path is the whole credential, so treat those URLs like passwords: the
chart's own nginx does not write them to its access log, but any proxy, WAF or
CDN you put in front will log the URI unless you tell it not to.

`onCallCalendarFeed.disabled: true` switches every feed URL off. Clients get a
`503` with `Retry-After: 3600`, keep the copy they already have and try again in
an hour; nothing is deleted, and flipping it back resumes the feeds.

The rate limits bound those public routes. `perTokenPerWindow` is the budget one
subscribed calendar gets (keyed on token + client address); `perIpPerWindow` is
the ceiling that survives a caller rotating tokens. Calendar clients poll about
hourly -- Apple Calendar every five minutes at most -- so the defaults leave
plenty of room for a whole team's clients behind one office address. The client
address is the one `trustedProxyHops` selects, so a deployment behind an extra
load balancer needs that set correctly for the per-address limit to mean
anything. The limiter fails open when the cache is unreachable: it is load control,
not the only thing guarding the token.

| Parameter                                    | Description                                                                             | Default |
|----------------------------------------------|-----------------------------------------------------------------------------------------|---------|
| `onCallCalendarFeed.disabled`                | Set to `true` to answer every feed URL with `503` + `Retry-After: 3600`.                | `false` |
| `onCallCalendarFeed.rateLimit.windowSeconds` | Length of the fixed rate-limit window.                                                  | `60`    |
| `onCallCalendarFeed.rateLimit.perTokenPerWindow` | Requests one token may make from one client address per window.                     | `60`    |
| `onCallCalendarFeed.rateLimit.perIpPerWindow` | Requests one client address may make across all tokens per window.                    | `3000`  |

## Help and Support

Where the server sends its people for help - the Help menu's support address,
chat and **Give feedback**, the footer's help page, OneUptime's GitHub links,
the mobile app prompts and what single sign-on says to someone who needs an
invitation - is set in Admin Dashboard > Settings > Help and Support. These
values set it for a new server, so a GitOps install needs no clicks after it
starts. They are read at start only while nothing is saved on that page: from
then on the page holds the settings, a change made there is kept, and a restart
never sets it back. A value changed here later is not applied; the server's log
says so, and the page is where it changes. Each value is checked as the page
checks it (a link starts with `https://`, `http://` or `mailto:`): one that would
be refused is left out, and the page and the log say why. See
[Help and Support](https://oneuptime.com/docs/self-hosted/help-and-support).

| Parameter                     | Description                                                                                           | Default |
|-------------------------------|-------------------------------------------------------------------------------------------------------|---------|
| `helpAndSupport.supportEmail` | Help > Support Email, Contact Support on Page not found, the crash screen and account emails: an email address, or `hidden`. | `""` (OneUptime's) |
| `helpAndSupport.chat`         | Help > Chat on Slack: a Slack, Microsoft Teams or other chat link, or `hidden`. Shown to signed-in people only. | `""` (OneUptime's) |
| `helpAndSupport.requestDemo`  | Help > Request Demo: `shown` or `hidden` (`true` or `false` work too).                                  | `""` (shown) |
| `helpAndSupport.giveFeedback` | Help > Give feedback: an email address, a link to a page of your own, or `hidden`.                      | `""` (this server's admins) |
| `helpAndSupport.helpLink`     | The footer's Help and Support, Contact on the sign-in pages and Support in the API reference: a link, or `hidden`. | `""` (OneUptime's) |
| `helpAndSupport.gitHub`       | OneUptime's GitHub links, Report a Bug or Request a Feature among them: `shown` or `hidden` (`true` or `false` work too). | `""` (shown) |
| `helpAndSupport.mobileApp`    | The Get the mobile app prompts: a link to a page of your own, such as your device manager's company portal, or `hidden`. | `""` (the app stores) |
| `helpAndSupport.inviteMessage`| What single sign-on says to someone who still needs an invitation: plain text, up to 1000 characters.  | `""` (OneUptime's) |

```yaml
helpAndSupport:
  supportEmail: it-help@example.com
  chat: https://example.slack.com/archives/C024BE91L
  gitHub: hidden
```

## ClickHouse disk

Whether the master admins are told that a ClickHouse disk is filling, and
whether OneUptime deletes the oldest telemetry to make room, is set in Admin
Dashboard > OneUptime Health > ClickHouse. These values set it once, when the
server is new, so a GitOps install needs no clicks after it starts. From then
on the page holds the settings: a value changed here later is not applied,
and the page is where it changes. Each value is checked as the page checks
it; one that would be refused is left out, and the server's log says why.
See [ClickHouse Disk](https://oneuptime.com/docs/self-hosted/clickhouse-disk).

| Parameter                                         | Description                                                                                      | Default |
|---------------------------------------------------|--------------------------------------------------------------------------------------------------|---------|
| `clickhouseCapacity.notifications.enabled`        | Email the master admins when a ClickHouse disk reaches `thresholdPercent`, again at 90%, and send an outage notification by push and SMS at 90%: `true` or `false`. | `""` (on) |
| `clickhouseCapacity.notifications.thresholdPercent` | The share of a disk used that the first email goes out at: a whole percent from 1 to 100.    | `""` (80) |
| `clickhouseCapacity.pruning.enabled`              | Permanently delete the oldest telemetry partitions once a disk reaches the pruning trigger: `true` or `false`. | `""` (off) |
| `clickhouseCapacity.pruning.thresholdPercent`     | The pruning trigger: a whole percent from 1 to 100.                                              | `""` (90) |
| `clickhouseCapacity.pruning.targetPercent`        | What pruning deletes down to: a whole percent from 1 to 100, lower than the trigger.             | `""` (80) |

```yaml
clickhouseCapacity:
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

To give ClickHouse more room instead, raise `clickhouse.persistence.size` (or
`clickhouseOperator.altinity.persistence.size`) and run `helm upgrade`: see
[Growing a data volume](databases.md#growing-a-data-volume).

## OneUptime's own telemetry

OneUptime can send its own traces, metrics and logs to a OneUptime project, or
to any backend that takes OTLP over HTTP. Every workload that sends them (the
app, the worker, the probes, the global Runner and the rest) gets these
settings.
[Monitor OneUptime](https://oneuptime.com/docs/self-hosted/monitor-oneuptime)
says where to send them, lists every metric, and gives the alerts to start
from; the notification metrics are described in
[Notification Delivery Metrics](https://oneuptime.com/docs/self-hosted/notification-delivery-metrics).

| Parameter | Description | Default |
|-----------|-------------|---------|
| `openTelemetryExporter.endpoint` | The OTLP endpoint, such as `https://oneuptime.example.com/otlp`. OneUptime adds `/v1/traces`, `/v1/metrics` and `/v1/logs` itself. | `nil` |
| `openTelemetryExporter.headers` | The headers it is sent with, each `name=value`, separated by `;`, or by `,` as in `OTEL_EXPORTER_OTLP_HEADERS`, such as `x-oneuptime-token=<a Server ingestion key>`. A signal is sent only with a header: one set here, or one set in `OTEL_EXPORTER_OTLP_HEADERS` or that signal's `OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS` (with `extraEnv`), which the exporters send as well. For a collector that asks for no header, such as an OpenTelemetry Collector, the Datadog Agent's or Prometheus's OTLP receiver, set it to `none` to send without one. | `nil` |
| `openTelemetryExporter.existingSecret.name` | A Secret of yours that holds the headers, under `existingSecret.headersKey` (empty: `headers`), so the token they carry is not in the values Helm stores either. Takes the place of `headers`, which are otherwise kept in the Secret `<release>-integrations`, in no pod spec. | `nil` |
| `openTelemetryExporter.metricsTemporality` | How its counters and histograms are sent: empty, the OpenTelemetry default, for running totals; `delta` for what happened since the last point, which a OneUptime project reads exactly. Sets `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE`. Keep it empty for a backend that reads running totals itself, such as Prometheus. | `nil` |
| `openTelemetryExporter.tracesSampleRatio` | The share of its own requests, jobs and cron runs whose traces are sent, from `0` to `1` (`OPENTELEMETRY_TRACES_SAMPLE_RATIO`). Empty sends them all. A trace is sent whole or not at all, decided alike in every pod; a job is traced when the request that queued it was, and OneUptime AI's own calls are always sent. Lower it on a busy installation to spend less CPU and memory on tracing; errors are still logged and counted. `OTEL_TRACES_SAMPLER` (and `OTEL_TRACES_SAMPLER_ARG`), set with `extraEnv`, replaces both ratios. | `nil` (`1`) |
| `openTelemetryExporter.ingestTracesSampleRatio` | The share of telemetry ingest requests (OTLP, logs, the compatible endpoints, uploads, probe collections) whose traces are sent, from `0` to `1` (`OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO`). Empty sends one in ten: they are most of the requests, and all alike. | `nil` (`0.1`) |
| `openTelemetryExporter.kubernetesClusterName` | Reported as `k8s.cluster.name`, so its pods group under this cluster in Topology. | `nil` |
| `openTelemetryExporter.captureAiMessageContent` | Record what OneUptime AI's own calls said, prompts and answers included (`OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT`). | `false` |
| `openTelemetryExporter.workflowAttributes` | Name the workflow in its metrics of workflow runs, as `workflow.id` and `workflow.name`, so an alert outside OneUptime can tell which workflow failed (`OPENTELEMETRY_WORKFLOW_ATTRIBUTES`). They then hold the names of the workflows of every project on the server, and a series for each. | `false` |

### Prometheus and Grafana

A Prometheus can scrape the same metrics, beside the export above or without
it. Each part is off by default.

| Parameter | Description | Default |
|-----------|-------------|---------|
| `metrics.prometheus.enabled` | Serve the metrics in Prometheus's text format at `/metrics` on `metrics.prometheus.port` (`OPENTELEMETRY_PROMETHEUS_PORT`), in the app, worker, critical-worker, telemetry-writer, ingest and probe pods, each through a ClusterIP Service of its own, `<release>-<workload>-metrics`. No ingress, Gateway route or LoadBalancer serves them. A workload whose `disableTelemetryCollection` is `true` records no metric and serves none. Counters and histograms are running totals, whatever `openTelemetryExporter.metricsTemporality` says. | `false` |
| `metrics.prometheus.port` | The port they are served on. | `9464` |
| `metrics.serviceMonitor.enabled` | A Prometheus Operator ServiceMonitor, `<release>-metrics`, that scrapes those Services; it turns `metrics.prometheus` on too. Rendered only where the cluster has the `monitoring.coreos.com/v1` ServiceMonitor CRD, which kube-prometheus-stack installs; elsewhere the install succeeds, and its notes say it was left out. | `false` |
| `metrics.serviceMonitor.interval`, `metrics.serviceMonitor.scrapeTimeout` | How often it scrapes, and how long it waits for an answer. Empty: your Prometheus's own. | `30s`, `nil` |
| `metrics.serviceMonitor.labels` | Labels your Prometheus selects ServiceMonitors by, such as `release: kube-prometheus-stack`. | `{}` |
| `metrics.prometheusRule.enabled` | A PrometheusRule, `<release>-metrics`, of alerts on these metrics: a job of the queue on-call paging runs on keeps failing, a scheduled job keeps failing, a queue's backlog keeps growing, event-loop lag over 500 ms, queries waiting for a database connection, over 5% of requests answered with a 5xx error, and a pod Prometheus cannot scrape. They read what the ServiceMonitor scrapes. Rendered only where the cluster has the PrometheusRule CRD. | `false` |
| `metrics.prometheusRule.labels` | Labels your Prometheus selects rules by. | `{}` |
| `metrics.grafanaDashboard.enabled` | A ConfigMap, `<release>-grafana-dashboard`, holding a Grafana dashboard of these metrics, labelled `grafana_dashboard: "1"` for the Grafana sidecar to load, as kube-prometheus-stack's does. | `false` |
| `metrics.grafanaDashboard.namespace` | The ConfigMap's namespace. Empty: the release's. | `nil` |
| `metrics.grafanaDashboard.annotations`, `metrics.grafanaDashboard.labels` | Its annotations, such as `grafana_folder: OneUptime`, and labels, which win over the chart's. | `{}` |

With kube-prometheus-stack, whose Prometheus selects by its release's name:

```yaml
metrics:
  serviceMonitor:
    enabled: true
    labels:
      release: kube-prometheus-stack
  prometheusRule:
    enabled: true
    labels:
      release: kube-prometheus-stack
  grafanaDashboard:
    enabled: true
```

What each metric and alert means is in
[Monitor OneUptime](https://oneuptime.com/docs/self-hosted/monitor-oneuptime).

## Integration credentials

The credentials you set in your values are kept in the Secret
`<release>-integrations`, each under the name of the variable that reads it,
and the pods read them there: none is in a pod spec, where anyone who can read
a Deployment, a Job or a CronJob could read it (Kubernetes' `view` role, which
cannot read Secrets, `kubectl describe`, Argo CD's UI). They are:

- the integrations' secrets: `gitHubApp`, `slackApp`, `microsoftTeamsApp`,
  `zoomApp`, `googleMeetApp`, `microsoftTeamsMeetingsApp`,
  `microsoftSignInApp`, `googleSignInApp`, `cloudConnect.aws`, each of
  `cloudMarketplace`'s, `twilio.authToken`, the password or key of `email`,
  and `billing`'s;
- `openTelemetryExporter.headers`, the token of OneUptime's own telemetry;
- `ssl.acme`'s `externalAccountBinding.hmacKey`, `dns01.cloudflare.apiToken`
  and `dns01.route53.secretAccessKey`;
- `vapid.privateKey`, `letsEncrypt.accountKey`, `captcha.secretKey`,
  `analytics.googleAnalytics.measurementProtocolApiSecret`,
  `marketing.webhook.secret`, `inboundEmail.webhookSecret`,
  `expo.accessToken`, `selfMonitoring.heartbeatUrl`, which holds its monitor's
  key, `selfMonitoring.heartbeatSecret`, `queueDashboard.secret` and
  `cronJobs.e2e.registeredUserPassword`.

The LLM's `vllm.apiKey` and `vllm.huggingFace.token` are kept in
`<release>-vllm` the same way. A pod restarts when a credential it reads
changes, as it did while the credential was in its spec. The Secret is kept on
`helm uninstall`, as the chart's other Secrets are. A credential you clear, or
move to a Secret of yours, can stay in it unread: to drop it, delete the
Secret (`kubectl delete secret <release>-integrations`) and run `helm upgrade`
right after, which writes it again with what is still set. With
`migrate.hook: true`, the migrate Job of an upgrade runs before Helm writes
the Secret: it reads the credentials as they were before that upgrade, and
none that the upgrade adds.

The nginx gateway gets only the two it reads, from the Secret: the telemetry
headers and the Let's Encrypt account key. It checks no CAPTCHA and sends no
web push, mobile push or analytics, so it gets no CAPTCHA secret key, VAPID
private key, Expo token or Google Analytics secret, nor any integration's
settings, the Global LLM Provider, the heartbeat's URL, or the marketing,
inbound email, heartbeat and queue dashboard secrets. The CAPTCHA site key and
the VAPID public key, which every browser is given, stay plain values.

Or keep any of them in a Secret of yours, in the release's namespace, and name
it in the block's `existingSecret`: the pods read it there, and the chart
keeps no copy. They read it when they start, so restart them after you change
it.

```yaml
gitHubApp:
  existingSecret:
    name: github-app            # keys: clientSecret, privateKey, webhookSecret
    privateKeyKey: private-key.pem   # a key of another name, for any of them
captcha:
  existingSecret:
    name: hcaptcha              # key: secretKey
```

| `existingSecret` of         | The keys it reads, unless you name others                                        |
|-----------------------------|----------------------------------------------------------------------------------|
| `gitHubApp`                 | `clientSecret`, `privateKey`, `webhookSecret` (`clientSecretKey`, `privateKeyKey`, `webhookSecretKey`) |
| `billing`                   | `privateKey`, `webhookSecret` (`privateKeyKey`, `webhookSecretKey`)              |
| `openTelemetryExporter`     | `headers` (`headersKey`)                                                         |
| `captcha`                   | `secretKey` (`secretKeyKey`)                                                     |
| `analytics.googleAnalytics` | `measurementProtocolApiSecret` (`measurementProtocolApiSecretKey`)               |
| `marketing.webhook`         | `secret` (`secretKey`)                                                           |
| `inboundEmail`              | `webhookSecret` (`webhookSecretKey`)                                             |
| `expo`                      | `accessToken` (`accessTokenKey`)                                                 |
| `selfMonitoring`            | `heartbeatUrl`, `heartbeatSecret` (`heartbeatUrlKey`, `heartbeatSecretKey`): see [Heartbeat](#heartbeat) |
| `queueDashboard`            | `secret` (`secretKey`)                                                           |
| `cronJobs.e2e`              | `registeredUserPassword` (`registeredUserPasswordKey`)                           |
| `vapid`                     | `privateKey` (`privateKeyKey`): see [Web push notifications](#web-push-notifications) |
| `letsEncrypt`               | `accountKey` (`accountKeyKey`)                                                   |
| `twilio`                    | `authToken` (`authTokenKey`): see [SMS and calls (Twilio)](#sms-and-calls-twilio) |
| `email`                     | the one password or key the settings read: `smtpPassword`, `smtpOAuthClientSecret`, `sendgridApiKey`, `amazonSesSecretAccessKey`, `mailgunApiKey`, `postmarkServerToken` or `resendApiKey` (`key`) |

The Secret takes the place of the value: set in both, the value is not read.
For `vapid`, `letsEncrypt`, `twilio` and `email`, the chart refuses the two
together and says which to clear. `slackApp`, `microsoftTeamsApp`, `zoomApp`,
`googleMeetApp`, `microsoftTeamsMeetingsApp`, `microsoftSignInApp`,
`googleSignInApp`, `cloudConnect.aws` and each of `cloudMarketplace`'s take an
`existingSecret` too, with every key named, as the comment of each block in
`values.yaml` shows.

## Other

| Parameter                          | Description                              | Default |
|------------------------------------|------------------------------------------|---------|
| `externalMcp.connectTimeoutInMs`   | Outbound timeout (ms) for External MCP handshakes, SSE opens, and OAuth token requests (1000–300000). Sets `EXTERNAL_MCP_CONNECT_TIMEOUT_MS`. | `20000` |
| `externalMcp.listTimeoutInMs`      | Outbound timeout (ms) for each External MCP `tools/list` page (1000–300000). Sets `EXTERNAL_MCP_LIST_TIMEOUT_MS`. | `30000` |
| `externalMcp.toolCallTimeoutInMs`  | Default outbound timeout (ms) for one External MCP `tools/call` request when the server does not set a per-server override in Project Settings (1000–3600000). Sets `EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS`. | `300000` |
| `securityEventConnections.allowServerAwsIdentity` | Let AWS Security Hub connections sign in as this server's own AWS identity (on Amazon EKS, its pods' IAM role) instead of with an access key. Everyone who can add a connection, in every project, can then read the findings that identity may read. Never applies when `billing.enabled` is `true`. Sets `SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY`. See [AWS Security Hub](https://oneuptime.com/docs/integrations/aws-security-hub). | `false` |
| `extraTemplates`                   | Extra templates to add to the deployment.| `[]`    |
| `script.workflowScriptTimeoutInMs` | Timeout for workflow scripts.            | `5000`  |
| `script.workflowTimeoutInMs`       | Wall-clock timeout for a workflow execution attempt. | `120000` |
| `dnsConfig`                        | Chart-wide fallback pod `dnsConfig` used by services that support DNS overrides (currently the probes) when they don't set their own. Ships an `ndots:1` + fallback-nameservers default to avoid `getaddrinfo EAI_AGAIN` — see [Probes](#probes). | `ndots:1` + `8.8.8.8`/`1.1.1.1` |
| `dnsPolicy`                        | Chart-wide fallback pod `dnsPolicy`. Left unset so Kubernetes uses `ClusterFirst` (in-cluster API keeps resolving). | `nil`   |

## Related pages

- [Databases](databases.md) — PostgreSQL, Valkey, and ClickHouse (built-in, external, and HA operators).
- [Custom domains](custom-domains.md) — status page domains and Let's Encrypt.
- [Production checklist](production-checklist.md) — hardening for real deployments.
