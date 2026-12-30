# Air-Gapped Installation

Install OneUptime on a Kubernetes cluster that has no route to the internet, or on a server of its own with [Docker Compose](#docker-compose). You carry a release's images and its signed Helm chart across, point the chart at your own registry, and license the Enterprise Edition offline. The images and the chart are the same as every other install's: there is no separate air-gapped edition.

:::cards
- [Bring the release across](#bring-the-release-across): One script saves every image and the chart, and loads them into your registry.
- [Install from your registry](#install-from-your-registry): The values that point the chart inward.
- [License the Enterprise Edition offline](#license-the-enterprise-edition-offline): A signed token, verified inside the install.
- [What still reaches out](#what-still-reaches-out): Every connection left, and what to use instead.
- [Docker Compose](#docker-compose): Install and update a single server from a bundle, or from your own registry.
:::

## Before you begin

- **A connected machine** that reaches the internet, with [Helm 3](https://helm.sh/docs/intro/install/) and one of `crane`, `skopeo` or `docker` to copy images.
- **A registry inside the gap** that your cluster pulls from, and a Kubernetes pull secret for it if it asks for credentials.
- **A machine inside the gap** that reaches that registry, with the same image tool, and `helm` and `kubectl` for the cluster.

## Bring the release across

:::steps
### Download the script

On the connected machine, download the script every OneUptime serves, OneUptime Cloud among them:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### See what the release runs

```bash
bash air-gap.sh images --version 14.0.102
```

It downloads the release's chart and prints every image it runs: OneUptime's own, and the PostgreSQL, ClickHouse and Valkey images the chart deploys. Add `--values values.yaml` so the images of anything your values turn on, such as PgBouncer, vLLM or the database operators, are listed too, and `--edition enterprise` for the Enterprise Edition.

### Check the signatures

While Sigstore can still be reached, check that each image and the chart are the ones OneUptime published: see [Supply Chain Security](/docs/self-hosted/supply-chain-security).

### Save the bundle

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

It writes the folder `oneuptime-air-gap-14.0.102`: every image as a file, the chart with its signature, `diagnose.sh`, which checks the install once it runs, and `SHA256SUMS`, a checksum for every file. It saves `linux/amd64` images; add `--platform linux/arm64` for an Arm cluster.

### Carry the folder across

Copy the whole folder into the gap, the way your network allows. Nothing in it needs the internet on the other side.

### Push it into your registry

On the machine inside the gap:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

It checks every file against `SHA256SUMS` first and stops, pushing nothing, if one differs. Then it pushes every image under your registry with the same name and tag, and prints the values that point the chart at it. Add `--insecure` if `crane` or `skopeo` should reach a registry with a certificate they do not trust.
:::

## Install from your registry

These values move every image to your registry with one setting, `global.imageRegistry`, and turn off each connection OneUptime makes on its own:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| Setting | What it does |
| --- | --- |
| `global.imageRegistry` | Takes OneUptime's images (the Runner's among them, which the chart's kubectl Jobs also run), and the PostgreSQL, ClickHouse, Valkey, PgBouncer and vLLM images, from your registry under the names `air-gap.sh push` used. |
| `image.tag` | Pins the release you carried across. |
| `imagePullSecrets` | Gives every pod the chart runs the pull secret for your registry. |
| `updateCheck.disabled` | Stops the daily check for new releases and security advisories against GitHub's API. See [Update and Security Checks](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Stops the daily check-in with `oneuptime.com`, and the sign-up form's offer of release emails from it. |
| `dnsConfig.nameservers` | Leaves out the public resolvers probes fall back to, so every lookup stays on your own DNS. |
| `probes.one.internetAccessCheckEnabled` | Stops the probe from asking well-known sites, such as `google.com`, whether it still reaches the internet: it reports every failed check as it is. On a [custom probe](/docs/probe/custom-probe) inside the gap, set `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Lets monitors and webhooks reach private addresses, which every address inside the gap is. See [Private Network Access](/docs/self-hosted/private-network-access). |

For the Enterprise Edition, add `type: enterprise-edition` under `image`. Then install from the chart in the bundle:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` leaves an image whose name already includes a registry as it is, such as CloudNativePG's `ghcr.io/cloudnative-pg/postgresql`. `air-gap.sh push` lists those images: set the value that names each one, such as `postgresOperator.cnpg.imageName`, to its copy in your registry. The operators the chart can install (KEDA, CloudNativePG and Altinity's ClickHouse operator) take their registry from their own values.

## License the Enterprise Edition offline

An Enterprise Edition install with no route out activates with a signed license token instead of a license key. A master admin reads the **instance ID** on **Admin Dashboard > Settings > License**, and OneUptime issues a token for that instance. The install verifies the token against the signing keys built into the release and never contacts OneUptime. See [Offline activation](/docs/self-hosted/enterprise#offline-activation-air-gapped-installs).

## Upgrade

Upgrades take the same path. Save the next release's bundle with `air-gap.sh save --version`, carry it across, push it, change `image.tag`, and read that release's notes in [Upgrading](/docs/installation/upgrading) before you run `helm upgrade` with the new chart. The chart runs the database migrations in a job of its own, inside your cluster.

## Docker Compose

A server that runs OneUptime with [Docker Compose](/docs/installation/docker-compose) takes each release across in a bundle of its own: every image its compose files run, the databases' and the backups' among them, and the release's files, which `npm start` and `npm run update` run. The same script saves it on the connected machine and loads it on the server. On the connected machine it needs git and an image tool, not Helm; the server needs what every Docker Compose install needs: Docker with Docker Compose, git and Node.js.

:::steps
### Save the release

On the connected machine:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

It writes the folder `oneuptime-air-gap-14.0.102`: every image as a file, the release's files as a git repository that holds that one release, and `SHA256SUMS`. Add `--edition enterprise` for the Enterprise Edition, and `--platform linux/arm64` for an Arm server. `--source` takes the release's files from your own copy of the OneUptime repository instead of GitHub.

### Carry it across

Copy the whole folder to the server, the way your network allows.

### Install it

On the server:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

It checks every file against `SHA256SUMS` first, and stops, changing nothing, if one differs. Then it loads every image into Docker under the name the compose files run it by, checks the release's files out into the new folder `oneuptime`, and writes its `config.env`, with `APP_TAG` set to the release. Set `HOST` there and the settings below, then start OneUptime: `cd oneuptime && npm start`.
:::

These settings in `config.env` turn off each connection OneUptime makes on its own, as the chart's values above do:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

The connections that are left are the ones under [What still reaches out](#what-still-reaches-out). Their settings are in `config.env` too: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` for MCP sign-in, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` for certificate revocation checks, and `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true`, or `CLAMAV_HOST` for ClamAV.

### Update from a bundle

Save the next release the same way, carry its folder across, and run in the install's folder:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Before it changes anything, `npm run update` checks every file of the bundle against `SHA256SUMS`, and that the bundle holds the edition this install runs, for this server's processor. It then takes the release's files from the bundle instead of GitHub, through the checks every update makes: the major-version guard, the backup and the room on the disk. It loads the images into Docker before the files move, skips `docker compose pull`, sets `APP_TAG` to the release and starts it. Read the release's notes in [Upgrading](/docs/installation/upgrading) first, and move one major version at a time, with a bundle for each. `npm run rollback` goes back the same way, from the bundle of the release it goes back to: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

When `npm run update` cannot reach GitHub and has no bundle, it says so, and how to update from one, and changes nothing.

### Use your own registry

To pull from a registry inside the gap instead, push the bundle into it, as for the chart:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Then set `IMAGE_REGISTRY` in `config.env` to the registry, as `push` prints it:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose then pulls every image from it, the databases' too, under the names Docker Hub gives them, such as `registry.example.com/oneuptime/app:14.0.102` and `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` and the off-site backup copy take theirs from it as well. A registry with a path, such as `registry.example.com:5000/oneuptime`, works the same way. Empty, the images come from Docker Hub.

The release's files still come across in its bundle: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` takes them from it and loads its images under your registry's names too, so nothing is pulled. With a mirror of the OneUptime repository inside the gap as the install's `origin`, `npm run update` takes the files from the mirror and pulls the images from your registry, once you have pushed the release there.

## What still reaches out

With the values above, OneUptime makes no connection out of your network on its own. What is left reaches out only when someone sets it up or uses it:

| Connection | When | Inside the gap |
| --- | --- | --- |
| Mobile app push | Someone signs in to the OneUptime mobile app on this server: push goes through OneUptime's push relay at `oneuptime.com`, or Expo with your own token. | Page people by email, webhook or a chat server on your network instead. See [Push Notifications](/docs/self-hosted/push-notifications). The app on an Android phone can get its pages through a push server you run: see [Page phones without Google](/docs/self-hosted/push-notifications#air-gapped-push-with-unifiedpush). For air-gapped mobile alerting without APNs/FCM, you can also publish directly to an internal MQTT broker using Enterprise [Custom Notification Channels](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport). Pair it with the auditable, zero-GMS pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) for MDM-managed Android alerting. |
| DNSSEC checks of DNS monitors | A DNS monitor with no DNS server of its own checks DNSSEC against `8.8.8.8`. | Give each DNS monitor your own DNS server. |
| Domain monitors | They read registration data from the registries' RDAP servers, found through IANA. | Leave domain monitors out. |
| Certificate revocation checks | For a monitor of an `https` address, the probe asks the certificate's issuer whether it has revoked it, at the address the certificate names. | Keep them for certificates from your own authority, which answers inside the gap. For certificates from a public one, set `probes.one.certificateRevocationCheckEnabled: false`: the probe otherwise waits a few seconds for each issuer it cannot reach. |
| MCP sign-in | An MCP client that names its metadata by an address is read from that address. | Set `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Certificates | The install orders a certificate from Let's Encrypt for its own address when you turn on `ssl.provision`, and for a status page's own domain that has none uploaded. | Serve its own address with your own certificate, from `ssl.certificate.existingSecret` (see [Use your own certificate](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), and upload a certificate for each status page's domain. To trust internal PKI CAs across OneUptime, ClickHouse S3/Ceph/MinIO backups and cold tiering, and the SIP Voice Gateway without disabling TLS verification, set `ssl.trustedCaBundle` in Helm or `TRUSTED_CA_CERTIFICATES_FILE` in Docker Compose. |
| Malware scanning | With `clamav.enabled`, the chart's ClamAV downloads its signatures from `database.clamav.net` when it starts, and keeps them up to date. | Point `clamav.privateMirror` at an internal CVD signature mirror (with `ssl.trustedCaBundle` for internal-CA HTTPS mirrors), set `clamav.disableFreshclam: true` with preloaded signatures in `clamav.existingSignaturesPvc`, or run a ClamAV daemon of your own and set `clamav.host` to its address. On Docker Compose, set `CLAMAV_PRIVATE_MIRROR` or `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integrations | Email, SMS and calls, Slack and Microsoft Teams, hosted AI models: each only once you set it up. | Use your own mail server, an [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway) and a [model you run](/docs/ai/llm-provider). |

[Connections out of your network](/docs/self-hosted/architecture#connections-out-of-your-network) lists every connection a self-hosted install makes, with the page for each.

## Troubleshooting

:::details push stops with "does not match SHA256SUMS"
A file changed on its way across. Copy the folder again; `push` pushes nothing until every file matches. `load` and `npm run update` stop the same way, before they load an image or change a file.
:::

:::details Pods stay in ImagePullBackOff
Check that `imagePullSecrets` names a secret that exists in the release's namespace, and that `kubectl describe pod` shows an image under your registry. An image that still names another registry is one `global.imageRegistry` leaves as written: see the note under [Install from your registry](#install-from-your-registry).
:::

:::details Something else does not work
Run the bundle's `diagnose.sh` on a computer whose `kubectl` reaches the cluster: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. It checks the pods, the databases and the address people open, and says what to fix. See [Check your installation](/docs/installation/kubernetes#check-your-installation).
:::

## Next steps

:::cards
- [Supply Chain Security](/docs/self-hosted/supply-chain-security): Check every image and the chart before they cross.
- [Hardening Guide](/docs/self-hosted/hardening): Lock the install down for a regulated network.
- [NIST SP 800-53 Control Mapping](/docs/self-hosted/nist-800-53): What OneUptime covers, and what stays yours.
- [Enterprise Edition](/docs/self-hosted/enterprise): Editions, licensing and offline activation.
:::
