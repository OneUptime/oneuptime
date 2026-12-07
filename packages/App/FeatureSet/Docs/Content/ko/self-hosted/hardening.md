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

- **No connection out on its own.** With the values in [Air-Gapped Installation](/docs/installation/air-gapped#install-from-your-registry), OneUptime makes no connection out of your network until someone sets up an integration. [Connections out of your network](/docs/self-hosted/architecture#네트워크-밖으로-나가는-연결) lists each one.
- **Network policies.** The chart creates no `NetworkPolicy`. Write your own: allow traffic into the ingress gateway only, allow the services to reach each other, the databases and your DNS, and deny all other egress. Then allow egress for each integration you set up, such as your mail server.
- **Private addresses.** Decide what monitors, webhooks and workflows may reach inside your network. See [Private Network Access](/docs/self-hosted/private-network-access).

## Encrypt traffic in transit

- Terminate TLS for the install's address at your load balancer or ingress, with a certificate from your own certificate authority. The install orders one from Let's Encrypt only when you turn on `ssl.provision`.
- `ssl.skipVerification`은 끈 채로 두세요. 이 값은 설치가 하는 모든 호출의 인증서 검사를 끕니다. 대신 `ssl.trustedCaBundle`로 내부 인증 기관을 신뢰하게 하세요. [자체 인증 기관 신뢰하기](/docs/self-hosted/private-network-access#자체-인증-기관-신뢰하기)를 참고하세요.
- Upload a certificate for each status page on a domain of its own: without one, the install orders it from Let's Encrypt. See [Status page certificates](/docs/status-pages/branding-and-domains#ssl-인증서).

## Hold up under a crowd

A status page draws its biggest crowd while something is down, when the app is busiest. The ingress gateway takes that load off the app:

- **The status page micro-cache.** The gateway keeps what the app answers about a status page that is open to everyone, for the seconds the app allows, answers the next visitors itself, and keeps serving it while the app restarts or fails. It keeps nothing of a private page, a page behind a password or single sign-on, or a page with an IP allowlist, and nothing asked for with an `Authorization` header. The one exception is a page's embedded status badge, which anyone with its link may see: a badge you turn off, or whose token you regenerate, still shows at its old link for up to 3 minutes. It is on by default: `NGINX_STATUS_PAGE_PROXY_CACHE=false` in `config.env`, or `nginx.statusPageProxyCache.enabled: false` in the Helm chart, turns it off.
- **The pages' own files.** The gateway also keeps the scripts, stylesheets and fonts of OneUptime's pages whose names change with their content, which the app lets anyone keep for a year, so a crowd's first visits load them from the gateway, even while the app restarts.
- **A rate limit per visitor address.** `NGINX_EDGE_RATE_LIMIT=true` in `config.env`, or `nginx.edgeRateLimit.enabled: true` in the Helm chart, holds each visitor address to 60 requests a second on the public status page and dashboard APIs, and 120 more at once, and answers `429` past that. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` and `NGINX_EDGE_RATE_LIMIT_BURST`, or `requestsPerSecond` and `burst`, change the numbers. Turn it on only where the gateway sees each visitor's own address: behind a proxy or load balancer that hides it, every visitor shares one limit. See [Visitor addresses](/docs/installation/docker-compose#방문자-주소), and `nginx.service.externalTrafficPolicy` in the Helm chart.

## Control who signs in

- **Single sign-on.** Sign people in with SAML or OpenID Connect against your identity provider, in every edition: see [SSO](/docs/identity/sso) and, for every project at once, [Global SSO](/docs/identity/global-sso). An identity provider that accepts PIV or CAC credentials brings them to OneUptime this way.
- **Require it.** Turn on **Require SSO to Sign In** for the whole server in **Admin Dashboard > Settings > Single Sign-On**: every project then requires SSO of everyone but master admins, and the sign-in page offers SSO alone.
- **Sign-in links.** The sign-in page offers to email people a link that signs them in without their password; two-factor authentication still applies. Turn off **Let people sign in with an emailed link** in **Admin Dashboard > Settings > Authentication** to take it off the page and stop links already sent. See [Sign in with an emailed link](/docs/introduction/your-account#이메일로-받은-링크로-로그인).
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

차트에 필요한 비밀번호와 키는 `values.yaml`에 넣지 말고, 직접 만든 Kubernetes Secret으로 차트의 `existingSecret` 값과 `externalSecrets`를 통해 주세요. [시크릿](/docs/self-hosted/secrets)은 각 항목과, 바꾸면 무엇이 깨지는지, 어떻게 교체하는지를 나열합니다. `encryptionSecret`은 그 페이지가 설명하는 교체 Job으로만 교체하세요. 새 값만 넣으면 저장된 모든 자격 증명을 읽을 수 없게 됩니다. `ENCRYPTION_SECRET`의 사본을 백업과 함께 보관하세요. 이 값 없이 복원한 백업은 그 안의 모든 자격 증명을 빈 값으로 읽습니다.

### 파일에서 시크릿 읽기

다음 설정은 각각 파일에서 가져올 수도 있습니다. `NAME_FILE`을 `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`처럼 파일 경로로 설정하면, OneUptime은 `NAME`을 그 파일에서 앞뒤의 공백과 줄바꿈을 뺀 채 읽습니다:

- `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`와 Valkey의 비밀번호: `VALKEY_PASSWORD`, `VALKEY_SENTINEL_PASSWORD`, `VALKEY_QUEUE_PASSWORD`, `VALKEY_QUEUE_SENTINEL_PASSWORD`
- 서버의 이메일 시크릿: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN`, `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`
- 이전과 같이 `DATABASE_PASSWORD`

`NAME`과 `NAME_FILE`이 모두 설정되어 있으면 파일이 우선합니다. OneUptime은 시작할 때 파일에서 읽은 각 설정의 이름을 로그에 남기고, `NAME`에 다른 값이 있었으면 그렇다고 알립니다. 파일의 내용은 절대 로그에 남기지 않습니다. 읽을 수 없거나 비어 있는 파일이 있으면 시작을 멈추고, 로그에 그 설정과 파일을 남깁니다.

### Docker Compose

`config.env`에는 Docker Compose 설치의 모든 비밀번호와 키가 들어 있으므로 소유자만 읽을 수 있어야 합니다:

- `npm start`와 설치 프로그램은 소유자만 읽고 쓸 수 있는(모드 `600`) `config.env`를 만듭니다. `config.example.env`에서 직접 복사한 `config.env`가 있으면 `npm start`가 시크릿을 써 넣기 전에 똑같이 합니다.
- `npm start`와 `npm run doctor`는 서버의 다른 사용자가 읽거나 바꿀 수 있는 예전 `config.env`에 대해 경고합니다. `npm run doctor -- --fix`로, 또는 다음 명령으로 비공개로 만드세요:

```bash
chmod 600 config.env
```

- `npm start`, `npm run update`, `npm run doctor`, `npm run backup`은 `config.env`의 소유자나 root로 실행하세요. 다른 사용자는 비공개 `config.env`를 읽을 수 없습니다. 이때 `npm start`와 `npm run doctor`는 멈추고, 파일이 누구 것인지와 무엇을 실행할지 알려 줍니다. 설치를 다른 사용자에게 넘기려면 `sudo chown <user> config.env`로 파일을 넘기세요.
- 어떤 컨테이너도 `config.env`를 읽지 않습니다. `npm start`가 설정을 Docker Compose에 넘깁니다. 비공개 `config.env`는 OneUptime 자체에는 아무것도 바꾸지 않습니다.

시크릿을 `config.env`에서 아예 빼려면 Docker secret으로 앱에 주세요. `ENCRYPTION_SECRET`의 경우:

:::steps
### 키를 파일에 넣기

OneUptime이 실행 중인 키를 앱만 읽을 수 있는 파일에 쓰세요. 앱은 UID 1000으로 실행됩니다. 같은 키를 유지하세요. 새 키로는 OneUptime이 암호화한 것을 읽을 수 없습니다.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### 파일을 앱에 주기

`docker-compose.yml` 옆에 `docker-compose.override.yml`을 만들거나, 이미 있는 파일에 다음을 추가하세요:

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

ingress는 앱에 인증서를 물어볼 수 없을 때만 키를 읽습니다.

### OneUptime이 파일을 가리키게 하기

`config.env`에서 `ENCRYPTION_SECRET`을 비우고 파일을 지정하세요:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime 다시 시작

```bash
npm start
```

앱은 키를 어디서 읽었는지 알려 줍니다:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

`ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`를 출력합니다.
:::

키의 사본을 백업과 함께 보관하세요. `npm run backup`은 데이터베이스를 저장하며, 복원한 데이터베이스에는 같은 `ENCRYPTION_SECRET`이 필요합니다.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN`, `GLOBAL_EMAIL_` 시크릿도 ingress 없이 같은 방법으로 옮길 수 있습니다. 앱만 이 값들을 읽기 때문입니다. `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD`는 `config.env`에 두세요. ingress, 프로브, Docker Compose가 실행하는 ClickHouse와 Valkey도 그곳에서 읽습니다.

### Kubernetes

차트는 각 파드에 Kubernetes Secret의 시크릿을 줍니다. 대신 자체 시크릿 저장소에서 읽으려면 [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/)와 저장소에 맞는 공급자(HashiCorp Vault, AWS Secrets Manager, Azure Key Vault, Google Secret Manager)로 시크릿을 파일로 마운트하세요. 그런 다음 각 파일을 `NAME_FILE`로 가리키세요.

릴리스의 네임스페이스에 키를 `encryption-secret`이라는 파일에 넣는 `SecretProviderClass`를 `oneuptime-secrets`라는 이름으로 만드세요. 그런 다음 `values.yaml`에 다음을 추가하세요:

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

최상위 `extraVolumes`, `extraVolumeMounts`, `extraEnv`는 이 시크릿을 읽는 모든 서비스에 닿으므로, 각 서비스가 같은 키를 읽습니다. 차트는 여전히 자체 Secret에서 `ENCRYPTION_SECRET`을 설정하지만 파일이 우선하며, 각 파드는 시작할 때 로그에 그 파일을 남깁니다.

설치가 실행 중인 키를 저장소에 넣으세요. 새 키로는 OneUptime이 암호화한 것을 읽을 수 없습니다. 다음 명령은 차트가 만든 키를 출력합니다:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

HashiCorp Vault라면 그 CSI 공급자를 쓰세요. Vault Agent Injector는 각 파드에 어노테이션이 필요한데, 차트는 어노테이션을 추가할 수 없게 되어 있습니다. 차트가 실행하는 데이터베이스의 비밀번호는 차트의 Secret에 그대로 남습니다. 데이터베이스가 그곳에서 읽기 때문입니다.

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

게이트웨이는 설치 자체 주소의 HTTPS 포트에서는 그 주소의 TLS를 직접 종료할 때만 HTTP/2를 사용합니다. 즉 Let's Encrypt 인증서(Docker Compose에서는 `PROVISION_SSL=true`, Kubernetes에서는 `ssl.provision: true`)나 직접 준비한 인증서(`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`)를 쓸 때입니다. gRPC로 OTLP를 받는 포트인 4317에서는 TLS 없이 HTTP/2를 사용합니다. 직접 운영하는 로드 밸런서나 ingress가 그 앞에서 TLS를 종료하면, 게이트웨이는 HTTPS 포트에서 HTTP/1.1만 사용합니다.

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
| 읽을 수 있는 파일에 두지 않는 시크릿 | 소유자만 읽을 수 있는 `config.env`, Docker secret이나 CSI 시크릿 볼륨을 쓰는 `NAME_FILE` 설정 |
| FIPS 140-validated cryptography | Your load balancer, ingress and storage, as above |

## Next steps

:::cards
- [NIST SP 800-53 Control Mapping](/docs/self-hosted/nist-800-53): Each control family, what OneUptime covers, what stays yours.
- [Supply Chain Security](/docs/self-hosted/supply-chain-security): Check every image and the chart before they run.
- [Air-Gapped Installation](/docs/installation/air-gapped): Carry a release into a network with no internet.
:::
