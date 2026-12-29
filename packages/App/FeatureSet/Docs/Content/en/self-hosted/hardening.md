# Hardening Guide

Lock a self-hosted OneUptime down for a regulated or air-gapped network: run its containers with the least privilege they need, keep its traffic inside your boundary, and turn on the controls that security reviews ask for. Each section names the setting that does it.

There is no DISA STIG for OneUptime. This guide follows what STIG and SRG reviews commonly ask of an application on Kubernetes, and says where a requirement is met by your platform rather than by OneUptime. Your assessor decides what your authorization needs.

:::cards
- [Least privilege](#run-the-containers-with-least-privilege): What each container may do, and which ones may do more and why.
- [Network](#keep-traffic-inside-your-boundary): No connection out on its own, and network policies.
- [Identity](#control-who-signs-in): Single sign-on for everyone, two factors, session limits.
- [FIPS 140](#cryptography-and-fips-140): What OneUptime's images use, and where a validated module goes.
:::

## Run the containers with least privilege

The Helm chart gives each container what it needs and no more, with nothing to set. OneUptime's services run as UID 1000, the ingress gateway as nginx's own user, and the probe as UID 65532. None of them runs as root, gains rights while it runs, or holds a token for the Kubernetes API. They run under the `RuntimeDefault` seccomp profile, on a root file system they cannot write to.

Some containers keep more, on purpose:

| Container | What it keeps | Why |
| --- | --- | --- |
| PostgreSQL and ClickHouse | They start as root, then become a user of their own. | To give that user the data an install already has. |
| Probe | The `NET_RAW` and `NET_BIND_SERVICE` capabilities | To ping and to receive on ports below 1024. |
| Global Runner | The right to switch users | To run each step as a user of its own. |

To take these away too, as a namespace that enforces Pod Security `restricted` requires, set one value. Each step then runs as the Runner's own user:

```yaml title="values.yaml"
platform:
  preset: restricted
```

On OpenShift, set `openshift`, and on GKE Autopilot `gke-autopilot`. [What each container may do](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) lists every container and its user. What you set in a service's own `podSecurityContext` or `containerSecurityContext` wins over the chart's.

The chart sets no CPU limits, on purpose. A container that reaches one is stopped for the rest of each tenth of a second, even on an idle node, and every request it is answering waits. Set `<service>.resources.limits.cpu` if a policy of yours asks for them.

## Keep traffic inside your boundary

- **No connection out on its own.** With the values in [Air-Gapped Installation](/docs/installation/air-gapped#install-from-your-registry), OneUptime makes no connection out of your network until someone sets up an integration. [Connections out of your network](/docs/self-hosted/architecture#connections-out-of-your-network) lists each one.
- **Network policies.** The chart creates no `NetworkPolicy`. Write your own: allow traffic into the ingress gateway only, allow the services to reach each other, the databases and your DNS, and deny all other egress. Then allow egress for each integration you set up, such as your mail server.
- **Private addresses.** Decide what monitors, webhooks and workflows may reach inside your network. See [Private Network Access](/docs/self-hosted/private-network-access).
- Air-gapped malware scanning: when using bundled ClamAV (`clamav.enabled: true` or `COMPOSE_PROFILES=clamav`), set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) to an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), or set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc` so ClamAV never connects to `database.clamav.net`.

## Encrypt traffic in transit

- Terminate TLS for the install's address at your load balancer or ingress, with a certificate from your own certificate authority. The install orders one from Let's Encrypt only when you turn on `ssl.provision`.
- Leave `ssl.skipVerification` off. It turns off certificate checks for every call the install makes; trust your internal certificate authority instead, with `ssl.trustedCaBundle`. See [Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority).
- Upload a certificate for each status page on a domain of its own: without one, the install orders it from Let's Encrypt. See [Status page certificates](/docs/status-pages/branding-and-domains#ssl-certificates).

## Hold up under a crowd

A status page draws its biggest crowd while something is down, when the app is busiest. The ingress gateway takes that load off the app:

- **The status page micro-cache.** The gateway keeps what the app answers about a status page that is open to everyone, for the seconds the app allows, answers the next visitors itself, and keeps serving it while the app restarts or fails. It keeps nothing of a private page, a page behind a password or single sign-on, or a page with an IP allowlist, and nothing asked for with an `Authorization` header. The one exception is a page's embedded status badge, which anyone with its link may see: a badge you turn off, or whose token you regenerate, still shows at its old link for up to 3 minutes. It is on by default: `NGINX_STATUS_PAGE_PROXY_CACHE=false` in `config.env`, or `nginx.statusPageProxyCache.enabled: false` in the Helm chart, turns it off.
- **The pages' own files.** The gateway also keeps the scripts, stylesheets and fonts of OneUptime's pages whose names change with their content, which the app lets anyone keep for a year, so a crowd's first visits load them from the gateway, even while the app restarts.
- **A rate limit per visitor address.** `NGINX_EDGE_RATE_LIMIT=true` in `config.env`, or `nginx.edgeRateLimit.enabled: true` in the Helm chart, holds each visitor address to 60 requests a second on the public status page and dashboard APIs, and 120 more at once, and answers `429` past that. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` and `NGINX_EDGE_RATE_LIMIT_BURST`, or `requestsPerSecond` and `burst`, change the numbers. Turn it on only where the gateway sees each visitor's own address: behind a proxy or load balancer that hides it, every visitor shares one limit. See [Visitor addresses](/docs/installation/docker-compose#visitor-addresses), and `nginx.service.externalTrafficPolicy` in the Helm chart.

## Control who signs in

- **Single sign-on.** Sign people in with SAML or OpenID Connect against your identity provider, in every edition: see [SSO](/docs/identity/sso) and, for every project at once, [Global SSO](/docs/identity/global-sso). An identity provider that accepts PIV or CAC credentials brings them to OneUptime this way.
- **Require it.** Turn on **Require SSO to Sign In** for the whole server in **Admin Dashboard > Settings > Single Sign-On**: every project then requires SSO of everyone but master admins, and the sign-in page offers SSO alone.
- **Sign-in links.** The sign-in page offers to email people a link that signs them in without their password; two-factor authentication still applies. Turn off **Let people sign in with an emailed link** in **Admin Dashboard > Settings > Authentication** to take it off the page and stop links already sent. See [Sign in with an emailed link](/docs/introduction/your-account#sign-in-with-an-emailed-link).
- **Two factors.** People who sign in with a password can add an authenticator app or a security key as a second factor.
- **Two factors for master admins.** Turn on **Require two-factor authentication of every master admin** in **Admin Dashboard > Settings > Authentication**, and every master admin who signs in with a password or an emailed link takes a second step too, including one made master admin later. Turning it on signs out the master admins who have none, except in the session that turned it on, and each of them sets up an authenticator app or a security key at their next sign-in. While it is on, no master admin can turn theirs off. Master admins whose accounts single sign-on made are left out: their identity provider asks for the second factor. Only when they sign in with an emailed link do they take a second step too.
- **Accounts.** Create and remove accounts from your identity provider with [SCIM](/docs/identity/scim) (Enterprise Edition), so someone who leaves loses access when their account goes.
- **Invite suggestions.** As people type an address to invite, OneUptime suggests their project's own people, and offers every account on the server to master admins alone. Leave **Suggest every account on this server** off in **Admin Dashboard > Settings > Authentication** if the server hosts more than one organization: turned on, it shows anyone who may invite people to a project the name and email of every account on the server.
- **Joining without an invitation.** Whoever is added to a team accepts an invitation first. Leave **Add people to teams without an invitation** off in **Admin Dashboard > Settings > Authentication** if the server hosts more than one organization: turned on, anyone who may add people to a team can bring any account on the server into their project without asking its owner. See [Add people without an invitation](/docs/permissions/inviting-people#add-people-without-an-invitation).
- **Sessions.** Limit how long a sign-in lasts, and how long it may sit unused, with [Session Length](/docs/self-hosted/session-length) (Enterprise Edition).
- **Least privilege.** Give each person, team and API key only the permissions it needs, and an expiry date to each API key. See [Permissions](/docs/permissions/index).

### Let a master admin back in

A master admin who lost their second step or their password asks another master admin to reset it. The only one is let back in from where OneUptime runs, with one command:

:::tabs
@tab Docker Compose
From the folder OneUptime was installed in:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

The command removes the account's authenticator apps, passkeys, security keys and backup codes, ends its sessions, and prints a link to choose a new password with. The link works once, within a day, for whoever has it. Where a second step was asked for before, it still is: the account sets up a new one at its next sign-in. The command works for master admins alone, and is recorded in the [audit log](/docs/configuration/audit-logs) (Enterprise Edition) of their projects.

On the standalone quickstart, run `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Record what happens

- Turn on [Audit Logs](/docs/configuration/audit-logs) (Enterprise Edition) in every project. Each entry records who acted, what they did to which resource, and the change; nobody can edit or delete an entry, and it is kept for 7 to 180 days.
- Send entries to your SIEM, syslog receiver or storage as they are recorded, to keep them longer: see [Audit Log Export](/docs/configuration/audit-log-export).
- The Kubernetes audit log, and the logs of your load balancer and nodes, come from your platform.

## Keep secrets in your secret store

Give the chart the passwords and keys it needs as Kubernetes secrets you create, through the chart's `existingSecret` values and `externalSecrets`, rather than in `values.yaml`. [Secrets](/docs/self-hosted/secrets) lists each of them, what changing it breaks, and how to rotate it. Rotate `encryptionSecret` only with the rotation Job it describes: a new value alone makes every stored credential unreadable. Keep a copy of `ENCRYPTION_SECRET` with your backups: a backup restored without it reads every credential it holds as empty.

### Read secrets from files

Each of these settings can come from a file instead. Set `NAME_FILE` to the file's path, such as `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, and OneUptime reads `NAME` from the file, without the spaces and line breaks around it:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` and `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, and Valkey's passwords: `VALKEY_PASSWORD` and `VALKEY_SENTINEL_PASSWORD`
- The server's email secrets: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` and `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` and `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, as before

When both `NAME` and `NAME_FILE` are set, the file wins. As it starts, OneUptime's log names each setting it read from a file, and says when `NAME` held another value. It never logs what a file holds. A file it cannot read, or an empty one, stops it, and the log names the setting and the file.

### Docker Compose

`config.env` holds every password and key of a Docker Compose install, so only its owner should read it:

- `npm start` and the installer create `config.env` readable and writable by its owner alone (mode `600`). So does `npm start` with a `config.env` you copied from `config.example.env` yourself, before it writes the secrets into it.
- `npm start` and `npm run doctor` warn about an older `config.env` that other users of the server can read or change. Make it private with `npm run doctor -- --fix`, or with:

```bash
chmod 600 config.env
```

- Run `npm start`, `npm run update`, `npm run doctor` and `npm run backup` as the user who owns `config.env`, or as root. Another user cannot read a private `config.env`: `npm start`, `npm run update` and `npm run doctor` stop, and say whose it is and what to run. To hand the install to another user, give them the file with `sudo chown <user> config.env`.
- No container reads `config.env`: `npm start` hands its settings to Docker Compose. A private `config.env` changes nothing for OneUptime itself.

To keep a secret out of `config.env` altogether, give it to the app as a Docker secret. For `ENCRYPTION_SECRET`:

:::steps
### Put the key in a file

Write the key OneUptime runs with into a file that only the app can read. The app runs as UID 1000. Keep the same key: a new one cannot read what OneUptime has encrypted.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Give the file to the app

Create `docker-compose.override.yml` next to `docker-compose.yml`, or add this to yours:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

The ingress reads the key only when it cannot ask the app for its certificates.

### Point OneUptime at the file

In `config.env`, empty `ENCRYPTION_SECRET` and name the file:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Start OneUptime again

```bash
npm start
```

The app says where it read the key:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

It prints `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Keep a copy of the key with your backups: `npm run backup` saves the database, and a restored database needs the same `ENCRYPTION_SECRET`.

To rotate a key kept in a file without putting the old key back in `config.env`, copy the old key into a second secret file, mount it for the app, and set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path while the rotation runs.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` and the `GLOBAL_EMAIL_` secrets move the same way, without the ingress: only the app reads them. Keep `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` and `VALKEY_PASSWORD` in `config.env`: the ingress, the probes, and the ClickHouse and Valkey that Docker Compose runs read them from there too.

### Kubernetes

The chart gives each pod its secrets from Kubernetes Secrets. To read them from your secret store instead, mount them as files with the [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) and its provider for your store: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault or Google Secret Manager. Then point `NAME_FILE` at each file.

Create a `SecretProviderClass` named `oneuptime-secrets` in the release's namespace that puts the key in a file named `encryption-secret`. Then add to `values.yaml`:

```yaml title="values.yaml"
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

The top-level `extraVolumes`, `extraVolumeMounts` and `extraEnv` reach every service that reads these secrets, so each one reads the same key. The chart still sets `ENCRYPTION_SECRET` from its Secret: the file wins, and each pod's log names the file as it starts.

To rotate a key mounted from your secret store without copying the old key into a Kubernetes Secret, mount the old key as a second file (such as `/mnt/secrets/encryption-secret-previous`) and set `encryptionSecretRotation.previousSecret.file` to its path. The chart sets `ENCRYPTION_SECRET_PREVIOUS_FILE` on every pod and on the rotation Job.

With `ONEUPTIME_SECRET_FILE`, `helm test`, the doctor CronJob and the CloudNativePG backup report read the cluster key from the same file, so the chart mounts the volume that holds it in their pods too. The two CronJobs run as service accounts of their own, `<release>-doctor` and `<release>-postgresql-cnpg-backup-report`: a store that lets service accounts in by name must let them in too.

Put the key the install runs with in your store. A new key cannot read what OneUptime has encrypted. This prints the key the chart made:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

With HashiCorp Vault, use its CSI provider. The Vault Agent Injector needs annotations on each pod, which the chart does not let you add. The passwords of the databases the chart runs stay in the chart's Secrets: the databases read them from there.

## Protect data at rest

OneUptime keeps configuration and the job queues in PostgreSQL, telemetry in ClickHouse, and the cache in Valkey. Encrypt the volumes they use with your storage platform. Back them up, and test restores: the Enterprise Edition backs up PostgreSQL and ClickHouse to S3-compatible storage you run, as [Backups](/docs/installation/backups) describes.

ClickHouse also keeps records of its own. It writes every query it runs into `system.query_log`, with its values filled in, and at the `debug` and `trace` log levels it writes the conditions it plans into its server log and `system.text_log`. The security scans send the words they look for so that none of these records holds them, at any log level. The reads that compare a person's values send them the same way, and on a cluster they also stay out of the query each shard is sent and writes down: an address someone searches for beside the token a scrub rule hides it behind, a security case's emails, addresses, URLs and hashes, the values looked up in threat intelligence, a watchlist's entries, the addresses whose network traffic is read, a metric name that holds a value, and a data type's patterns, your own included. If you set ClickHouse to its older analyzer (`enable_analyzer = 0`), the `trace` lines of some versions, 24.8 among them, can still show a value one of these reads looks up by an index. Other reads send their values as they are, such as the text of a log search or an address typed into a filter. OneUptime's own ClickHouse logs at `warning` and keeps its system logs for a limited time. If you run your own ClickHouse, do the same: set `<logger><level>warning</level></logger>`, and a TTL on `system.query_log` and `system.text_log`, as the files in [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) do.

## Patch

Check each release before it runs, as [Supply Chain Security](/docs/self-hosted/supply-chain-security) shows, and read its notes in [Upgrading](/docs/installation/upgrading). OneUptime publishes its security advisories on GitHub; on a network without internet access, the [update check](/docs/self-hosted/update-checks) can read them from a mirror and tell your master admins when one affects the version you run.

The ingress gateway runs nginx, which OneUptime builds into its `nginx` image, so nginx's security fixes reach you in OneUptime's releases. To see which nginx your gateway runs (on Docker Compose, from the folder you installed OneUptime in):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### Turn HTTP/2 off until you can upgrade

The gateway speaks HTTP/2 on the HTTPS port of your install's own address only when it terminates TLS for that address itself, with a Let's Encrypt certificate (`PROVISION_SSL=true` on Docker Compose, `ssl.provision: true` on Kubernetes) or your own (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), and without TLS on its OTLP over gRPC port, 4317. When a load balancer or ingress of your own terminates TLS in front of it, the gateway speaks HTTP/1.1 only on the HTTPS port.

So when nginx fixes a vulnerability in HTTP/2 and you cannot upgrade OneUptime yet, turn HTTP/2 off on a gateway that terminates TLS. Upgrading is the fix, and this setting closes HTTP/2 until you can. For example, nginx 1.30.7 fixed CVE-2026-123007 and CVE-2026-123633, which let anyone who can reach the gateway crash its worker processes, and possibly run code in them. A gateway on an older nginx has both, and comes from a release that does not have this setting yet: upgrade it.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Then recreate the containers with the new `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Then apply it:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

The gateway's log then says `HTTP/2 is off`. A request that asks for HTTP/2 gets HTTP/1.1: this prints `1.1` while HTTP/2 is off, and `2` while it is on.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **What stops working.** OTLP over gRPC to your install's address. gRPC needs HTTP/2, so the gateway refuses an exporter's connection, and the exporter reports a TLS error about the application protocol. OTLP over HTTP keeps working, and browsers switch to HTTP/1.1.
- **How long it lasts.** Until you set it back: `NGINX_HTTP2=on`, or `nginx.http2: true` on Kubernetes. Restarts and upgrades keep it, so set it back once your gateway runs a fixed nginx. Until then, `npm start` and `npm run doctor` on Docker Compose, and `helm install` and `helm upgrade` on Kubernetes, say that it is off.
- **What it does not fix.** Anything outside HTTP/2. nginx 1.30.7 also fixed CVE-2026-118899, a denial of service over TLS 1.3 that reaches every HTTPS listener with a certificate, including those of status pages on domains of their own. Only upgrading fixes that.

## Cryptography and FIPS 140

OneUptime's images are not FIPS 140-validated builds. Its services are built with the cryptographic libraries they use, such as OpenSSL and AWS-LC, and none of these is a FIPS 140-validated module. PostgreSQL, ClickHouse and Valkey use their own cryptographic libraries. Running your nodes in FIPS mode does not change what runs inside the containers.

Where FIPS 140-validated cryptography is required:

- Terminate TLS from outside the cluster at a load balancer or ingress controller that uses a validated module, and keep the cluster's internal network inside your boundary.
- Encrypt the databases' volumes with your storage platform's validated module.
- Talk to [OneUptime](mailto:sales@oneuptime.com) about your requirements.

### Post-quantum cryptography (TLS 1.3 hybrid key exchange)

When OneUptime's nginx ingress terminates TLS (for custom-domain status pages, or for your install's address with `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), it defaults to `TLSv1.2 TLSv1.3` and prioritizes post-quantum hybrid ML-KEM key-exchange groups ahead of classical ECDHE fallback:

- **Default hybrid groups:** `X25519MLKEM768`, `SecP256r1MLKEM768`, and `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM combined with classical X25519 / NIST P-256 / P-384), with automatic fallback to `X25519`, `prime256v1`, `secp384r1`, and `secp521r1` for clients that do not advertise hybrid groups.
- **Strict TLS 1.3 or custom groups:** Set `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` in Helm) to disallow TLS 1.2, or override `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` in Helm) to customize the OpenSSL group list. Deprecated protocols (`TLSv1`, `TLSv1.1`, `SSLv3`) are never accepted. The ingress offers only the groups the OpenSSL its nginx links knows, in your order, and its log names any it left out, such as the ML-KEM groups before OpenSSL 3.5, or a typo: with none it knows, it offers `auto`, OpenSSL's own choice.
- **Observability and verification:** Every HTTPS line in the ingress access log records `tls_proto`, `tls_cipher`, and `tls_group` (`$ssl_curve`), so you can audit how much traffic negotiates hybrid ML-KEM versus classical ECDHE. You can also test a live endpoint with OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

This protects TLS 1.3 key agreement against harvest-now, decrypt-later collection. X.509 server certificates remain classical (ECDSA/RSA) pending public CA and browser standardization for post-quantum signatures, and the FIPS 140 note above still applies.

## Checklist

| Requirement | Where it is met |
| --- | --- |
| Containers run without root, without privilege escalation, with capabilities dropped | The Helm chart's defaults, and `platform.preset: restricted` for the databases, the Probe and the global Runner |
| No outbound connections that are not needed | The air-gapped values, and your network policies |
| Encrypted transport | TLS at your load balancer or ingress |
| Central sign-in, multi-factor authentication | SSO with **Require SSO to Sign In**, your identity provider's factors |
| Account lifecycle | SCIM from your identity provider |
| Session limits | Session Length |
| Tamper-proof audit trail, kept centrally | Audit Logs and Audit Log Export |
| Software from a known source | Image and chart signatures, SBOMs, vulnerability reports |
| Secrets kept out of readable files | `config.env` readable by its owner alone; `NAME_FILE` settings with Docker secrets or a CSI secrets volume |
| FIPS 140-validated cryptography | Your load balancer, ingress and storage, as above |

## Next steps

:::cards
- [NIST SP 800-53 Control Mapping](/docs/self-hosted/nist-800-53): Each control family, what OneUptime covers, what stays yours.
- [Supply Chain Security](/docs/self-hosted/supply-chain-security): Check every image and the chart before they run.
- [Air-Gapped Installation](/docs/installation/air-gapped): Carry a release into a network with no internet.
:::
