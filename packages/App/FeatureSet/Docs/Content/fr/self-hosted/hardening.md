# Hardening Guide

Lock a self-hosted OneUptime down for a regulated or air-gapped network: run its containers with the least privilege they need, keep its traffic inside your boundary, and turn on the controls that security reviews ask for. Each section names the setting that does it.

There is no DISA STIG for OneUptime. This guide follows what STIG and SRG reviews commonly ask of an application on Kubernetes, and says where a requirement is met by your platform rather than by OneUptime. Your assessor decides what your authorization needs.

:::cards
- [Least privilege](#run-the-containers-with-least-privilege): Security contexts, and which containers run as root and why.
- [Network](#keep-traffic-inside-your-boundary): No connection out on its own, and network policies.
- [Identity](#control-who-signs-in): Single sign-on for everyone, two factors, session limits.
- [FIPS 140](#cryptography-and-fips-140): What OneUptime's images use, and where a validated module goes.
:::

## Run the containers with least privilege

The App, the worker and the telemetry writer run as the image's `node` user, UID 1000. Tell Kubernetes so, and take away what they never use:

```yaml title="values.yaml"
app:
  podSecurityContext:
    runAsNonRoot: true
    runAsUser: 1000
    seccompProfile:
      type: RuntimeDefault
  containerSecurityContext:
    allowPrivilegeEscalation: false
    capabilities:
      drop:
        - ALL
```

Set the same under `worker` and `telemetryWriter` when you run them. Each service takes its own `podSecurityContext` and `containerSecurityContext`; the top-level ones apply to every service that sets none. Try the settings on a staging cluster first, with your own admission policies.

Two containers start as root, on purpose:

| Container | Why | What limits it |
| --- | --- | --- |
| Probe | It runs each synthetic browser check as a different low-privilege user, which only root can switch to. | `probeContainerSecurityContext` by default: no privilege escalation, every capability dropped but the six it needs, and the `RuntimeDefault` seccomp profile. |
| Ingress gateway (nginx) | It is the one entry point that serves the install. | Your network policies and the Kubernetes Pod Security level you enforce on its namespace. |

## Keep traffic inside your boundary

- **No connection out on its own.** With the values in [Air-Gapped Installation](/docs/installation/air-gapped#install-from-your-registry), OneUptime makes no connection out of your network until someone sets up an integration. [Connections out of your network](/docs/self-hosted/architecture#connexions-sortant-de-votre-réseau) lists each one.
- **Network policies.** The chart creates no `NetworkPolicy`. Write your own: allow traffic into the ingress gateway only, allow the services to reach each other, the databases and your DNS, and deny all other egress. Then allow egress for each integration you set up, such as your mail server.
- **Adresses privées.** Décidez ce que les moniteurs, les webhooks et les flux de travail peuvent atteindre à l'intérieur de votre réseau. Voir [Accès au réseau privé](/docs/self-hosted/private-network-access).

## Encrypt traffic in transit

- Terminate TLS for the install's address at your load balancer or ingress, with a certificate from your own certificate authority. The install orders one from Let's Encrypt only when you turn on `ssl.provision`.
- Leave `ssl.skipVerification` off. It turns off certificate checks for every call the install makes; trust your internal certificate authority instead.
- Upload a certificate for each status page on a domain of its own: without one, the install orders it from Let's Encrypt. See [Status page certificates](/docs/status-pages/branding-and-domains#certificats-ssl).

## Hold up under a crowd

A status page draws its biggest crowd while something is down, when the app is busiest. The ingress gateway takes that load off the app:

- **The status page micro-cache.** The gateway keeps what the app answers about a status page that is open to everyone, for the seconds the app allows, answers the next visitors itself, and keeps serving it while the app restarts or fails. It keeps nothing of a private page, a page behind a password or single sign-on, or a page with an IP allowlist, and nothing asked for with an `Authorization` header. The one exception is a page's embedded status badge, which anyone with its link may see: a badge you turn off, or whose token you regenerate, still shows at its old link for up to 3 minutes. It is on by default: `NGINX_STATUS_PAGE_PROXY_CACHE=false` in `config.env`, or `nginx.statusPageProxyCache.enabled: false` in the Helm chart, turns it off.
- **The pages' own files.** The gateway also keeps the scripts, stylesheets and fonts of OneUptime's pages whose names change with their content, which the app lets anyone keep for a year, so a crowd's first visits load them from the gateway, even while the app restarts.
- **A rate limit per visitor address.** `NGINX_EDGE_RATE_LIMIT=true` in `config.env`, or `nginx.edgeRateLimit.enabled: true` in the Helm chart, holds each visitor address to 60 requests a second on the public status page and dashboard APIs, and 120 more at once, and answers `429` past that. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` and `NGINX_EDGE_RATE_LIMIT_BURST`, or `requestsPerSecond` and `burst`, change the numbers. Turn it on only where the gateway sees each visitor's own address: behind a proxy or load balancer that hides it, every visitor shares one limit. See [Visitor addresses](/docs/installation/docker-compose#adresses-des-visiteurs), and `nginx.service.externalTrafficPolicy` in the Helm chart.

## Control who signs in

- **Single sign-on.** Sign people in with SAML or OpenID Connect against your identity provider, in every edition: see [SSO](/docs/identity/sso) and, for every project at once, [Global SSO](/docs/identity/global-sso). An identity provider that accepts PIV or CAC credentials brings them to OneUptime this way.
- **Require it.** Turn on **Require SSO to Sign In** for the whole server in **Admin Dashboard > Settings > Single Sign-On**: every project then requires SSO of everyone but master admins, and the sign-in page offers SSO alone.
- **Sign-in links.** The sign-in page offers to email people a link that signs them in without their password; two-factor authentication still applies. Turn off **Let people sign in with an emailed link** in **Admin Dashboard > Settings > Authentication** to take it off the page and stop links already sent. See [Sign in with an emailed link](/docs/introduction/your-account#se-connecter-avec-un-lien-envoyé-par-e-mail).
- **Two factors.** People who sign in with a password can add an authenticator app or a security key as a second factor.
- **Accounts.** Create and remove accounts from your identity provider with [SCIM](/docs/identity/scim) (Enterprise Edition), so someone who leaves loses access when their account goes.
- **Invite suggestions.** As people type an address to invite, OneUptime suggests their project's own people, and offers every account on the server to master admins alone. Leave **Suggest every account on this server** off in **Admin Dashboard > Settings > Authentication** if the server hosts more than one organization: turned on, it shows anyone who may invite people to a project the name and email of every account on the server.
- **Sessions.** Limit how long a sign-in lasts, and how long it may sit unused, with [Session Length](/docs/self-hosted/session-length) (Enterprise Edition).
- **Least privilege.** Give each person, team and API key only the permissions it needs, and an expiry date to each API key. See [Permissions](/docs/permissions/index).

## Record what happens

- Turn on [Audit Logs](/docs/configuration/audit-logs) (Enterprise Edition) in every project. Each entry records who acted, what they did to which resource, and the change; nobody can edit or delete an entry, and it is kept for 7 to 180 days.
- Send entries to your SIEM, syslog receiver or storage as they are recorded, to keep them longer: see [Audit Log Export](/docs/configuration/audit-log-export).
- The Kubernetes audit log, and the logs of your load balancer and nodes, come from your platform.

## Keep secrets in your secret store

Donnez au chart les mots de passe et les clés dont il a besoin sous forme de secrets Kubernetes que vous créez, au moyen des valeurs `existingSecret` du chart et de `externalSecrets`, plutôt que dans `values.yaml`. [Secrets](/docs/self-hosted/secrets) liste chacun d'eux, ce que sa modification casse, et comment en faire la rotation. Ne faites la rotation de `encryptionSecret` qu'avec le Job de rotation que cette page décrit : une nouvelle valeur seule rend illisible chaque identifiant stocké. Conservez une copie de `ENCRYPTION_SECRET` avec vos sauvegardes : une sauvegarde restaurée sans elle lit comme vide chaque identifiant qu'elle contient.

## Protect data at rest

OneUptime keeps configuration in PostgreSQL, telemetry in ClickHouse, and the cache and queues in Valkey. Encrypt the volumes they use with your storage platform. Back them up, and test restores: the Enterprise Edition backs up PostgreSQL and ClickHouse to S3-compatible storage you run, as [Backups](/docs/installation/backups) describes.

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

The gateway speaks HTTP/2 only on the HTTPS port of your install's own address, and only when it terminates TLS for that address itself: with `PROVISION_SSL=true` on Docker Compose, or `ssl.provision: true` on Kubernetes. When a load balancer or ingress of your own terminates TLS in front of it, the gateway speaks HTTP/1.1 only.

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

OneUptime's images are not FIPS 140-validated builds. Its services run on Node.js, whose cryptography comes from the OpenSSL it is built with: Node.js uses a FIPS 140-validated module only when it is built against one and started in FIPS mode, and OneUptime's images are not built that way. PostgreSQL, ClickHouse and Valkey use their own cryptographic libraries. Running your nodes in FIPS mode does not change what runs inside the containers.

Where FIPS 140-validated cryptography is required:

- Terminate TLS from outside the cluster at a load balancer or ingress controller that uses a validated module, and keep the cluster's internal network inside your boundary.
- Encrypt the databases' volumes with your storage platform's validated module.
- Talk to [OneUptime](mailto:sales@oneuptime.com) about your requirements.

## Checklist

| Requirement | Where it is met |
| --- | --- |
| Containers run without root, without privilege escalation, with capabilities dropped | `app`, `worker` and `telemetryWriter` security contexts, as above; the Probe's defaults |
| No outbound connections that are not needed | The air-gapped values, and your network policies |
| Encrypted transport | TLS at your load balancer or ingress |
| Central sign-in, multi-factor authentication | SSO with **Require SSO to Sign In**, your identity provider's factors |
| Account lifecycle | SCIM from your identity provider |
| Session limits | Session Length |
| Tamper-proof audit trail, kept centrally | Audit Logs and Audit Log Export |
| Software from a known source | Image and chart signatures, SBOMs, vulnerability reports |
| FIPS 140-validated cryptography | Your load balancer, ingress and storage, as above |

## Next steps

:::cards
- [NIST SP 800-53 Control Mapping](/docs/self-hosted/nist-800-53): Each control family, what OneUptime covers, what stays yours.
- [Supply Chain Security](/docs/self-hosted/supply-chain-security): Check every image and the chart before they run.
- [Air-Gapped Installation](/docs/installation/air-gapped): Carry a release into a network with no internet.
:::
