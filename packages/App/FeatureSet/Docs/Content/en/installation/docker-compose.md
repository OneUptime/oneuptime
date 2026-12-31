# Docker Compose

Run a complete, free OneUptime instance on one Linux server with Docker Compose. This page takes you from a fresh server to a running instance, then covers HTTPS, production hardening, backups, updates and removal. To work on OneUptime's own code instead, see [Local Development](/docs/installation/local-development).

:::cards
- [Install OneUptime](#install-oneuptime): From a fresh server to your first account in five steps.
- [Set up HTTPS](#set-up-https): Let OneUptime get a certificate, or put your own proxy in front.
- [Production checklist](#production-checklist): What to settle before real traffic arrives.
- [Update OneUptime](#update-oneuptime): Move to the latest release.
:::

## How it works

Docker Compose runs every part of OneUptime as a container on your server. All traffic enters through the `ingress` container, which routes it to the `app`. The app keeps its data in PostgreSQL and ClickHouse. A bundled probe runs your monitors' checks and reports back through the ingress.

```mermaid title="The Docker Compose deployment"
flowchart TB
    Users["Users and agents"]
    Proxy["Your reverse<br/>proxy, optional"]
    Targets["Sites you monitor"]
    subgraph Server["Your server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Datastores"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"without<br/>a proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|results| Ingress
    Runner -->|jobs| App
    Probe -->|checks| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Service | Image | What it does |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Receives all traffic on ports 80 and 443 and routes it to the app. Serves HTTPS when OneUptime manages the certificate. |
| `app` | `oneuptime/app` | The dashboard, the API, status pages, telemetry ingest and the background workers. |
| `probe-1` | `oneuptime/probe` | A global probe that runs your monitors' checks. It uses the host's network. |
| `browser-runner` | `oneuptime/browser-runner` | The browsers `probe-1` runs synthetic monitors in, Chromium and Firefox. Nothing but `probe-1` reaches it. A probe you run yourself needs one of its own: see [Run synthetic monitors](/docs/probe/custom-probe#run-synthetic-monitors). |
| `global-runner` | `oneuptime/runner` | The bundled global Runner, which runs runbooks' JavaScript steps and OneUptime AI's code fixes for every project. |
| `postgres` | `postgres:17` | Configuration and state: monitors, incidents, users. Stored in the `postgres` volume. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetry: logs, metrics, traces and exceptions. Stored in the `clickhouse` volume. |
| `valkey` | `valkey/valkey:9.1-alpine` | A cache that several OneUptime servers share. One `app` keeps its cache in its own process, so this service does not start by itself: the `ha` profile in `COMPOSE_PROFILES` starts it, and so does any profile of the scale overlay. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

Without Valkey, the `app` keeps in its own memory what Valkey would hold. It writes that to PostgreSQL when it stops, so restarting or updating OneUptime loses nothing. When it is killed or its server fails, everyone it was about to page is still paged: only the last seconds of a few counts are lost, and somebody who was signing in at that moment starts again. When you give OneUptime a Valkey later, or turn it off again, what was counted moves along, and what must not be lost stays in PostgreSQL.

> [!NOTE]
> To run the `valkey` service, add `ha` to `COMPOSE_PROFILES` and set `VALKEY_HOST=valkey` in `config.env`. It runs [Valkey](https://valkey.io), the BSD-licensed fork of Redis 7.2, configured through the `VALKEY_*` settings. Any Redis-protocol server works: point `VALKEY_HOST` at a managed Redis if you prefer. These settings were named `REDIS_*` until 13.0.0; the old names are still read, and the container still answers to the hostname `redis`. An older `config.env` needs no edits: when its `VALKEY_HOST` or `REDIS_HOST` names the `valkey` service and nothing starts it, `npm start` empties that setting and says so.

For production at scale, or when you need high availability, use the [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) on Kubernetes instead: Docker Compose runs one copy of every service on one server. See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

## Requirements

Pick a server size by what you will run on it. Telemetry (logs, metrics, traces) is what drives memory and disk; see [Sizing & Capacity Planning](/docs/installation/sizing) once you know your volumes.

|                  | Recommended                             | Homelab minimum             |
| ---------------- | --------------------------------------- | --------------------------- |
| **Memory**       | 16 GB                                   | 8 GB                        |
| **CPU**          | 8 cores                                 | 4 cores                     |
| **Disk**         | 400 GB                                  | 20 GB                       |
| **System**       | Ubuntu 22.04, or another Debian, Ubuntu or RHEL-based Linux | The same              |
| **Architecture** | x86-64 (`amd64`) or ARM (`arm64`)       | The same                    |

The homelab minimum suits personal and experimental use — some users run OneUptime on a Raspberry Pi.

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

You also need:

- **Docker** with the **Docker Compose v2** plugin (the `docker compose` command).
- **Git**, to fetch OneUptime.
- **Node.js and npm**, which run the `npm start` and `npm run update` scripts that wrap Docker Compose.
- **Ports 80, 443 and 4317** free on the server. The table below lists every port OneUptime uses on the host.

| Host port | Used by | Setting | What it is for |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | The dashboard, the API, telemetry ingest and Let's Encrypt validation. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS for your instance when OneUptime manages the certificate, and for status pages and dashboards on custom domains. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC without TLS, from OpenTelemetry exporters and from your own proxy. Leave the setting empty to close it. See [Send OTLP over gRPC](#send-otlp-over-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Lets `npm run backup` and `restore.sh` reach PostgreSQL from the server itself. It is published on `127.0.0.1` only. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | The probe's own server. Nothing outside the server needs it. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Where `probe-1` hands it synthetic checks, on `127.0.0.1` only. When another program holds the port, `npm start` says so: set this to a free one. |
| 5140, UDP and TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog from your network devices. See [Network Events](/docs/monitor/network-events). |
| 2055, 4739 and 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX and sFlow from your network devices. See [Network Traffic](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP traps. When another program on the server holds the port, set one above 1024, such as `1162`, and send your devices' traps there. See [Network Device Monitor](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

These ports do not have to be free. When another program holds one, that receiver stays off and the rest of OneUptime runs. The probe's log says which port it could not open, and `npm run doctor` names the setting that moves it.

There is also a [video walkthrough](https://youtu.be/j1SWmMW2oL4) of the installation.

## Install OneUptime

On a new Ubuntu, Debian or RHEL-based server, one command can run the steps below for you. It installs Docker, Git and Node.js where they are missing, clones the release branch into a `oneuptime` folder, asks for the address people will use and runs `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

It also asks for the admin account's email and password and for your mail server, each of which Enter skips. Once OneUptime is up, it runs `npm run finish-setup`. That checks the admin account, HTTPS, email, with a test email to the admin, the probe and backups, and waits a few minutes for what comes on its own, such as the certificate from Let's Encrypt. It ends with one summary that says what to do for each that is not done. Run `npm run finish-setup` in the `oneuptime` folder to check again.

To install without questions, as from cloud-init, give the answers as environment variables. The comments at the top of the installer list them all. This command sets up HTTPS with Let's Encrypt, the admin account and email, and turns sign-up off:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

Run OneUptime in production this way: the installer sets up the [full repository install](#full-repository-install) below, which `npm run update`, `npm run backup`, `npm run restore` and `npm run doctor` keep running. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) is for trying OneUptime out.

### Standalone quickstart (no clone, no Node.js)

The quickstart runs OneUptime from one file, for trying it out: for a server you rely on, use the installer above. The quickstart has none of the full install's tools:

- `npm run update`, which adds new settings, sets changed defaults and stops before an update skips a major version: [Update the quickstart](#update-the-quickstart) downloads the file again instead.
- `npm run backup` and `npm run restore`, and what Server Setup in the Admin Dashboard shows of their backups: [Back up the quickstart](#back-up-the-quickstart) does it by hand.
- `npm run doctor`, and the checks `npm start` makes before and after it starts OneUptime: the quickstart has a doctor of its own, below.
- Memory limits sized to the server: with less than 16 GB of memory, set them in `.env` yourself, as the file's header shows.
- The low-RAM and scale overlays.
- OTLP over gRPC on port 4317, which the full install opens: the quickstart opens it only while `.env` sets `ONEUPTIME_OTLP_GRPC_PORT`, as the file's header shows.

If you already have Docker with the Compose v2 plugin and want to start OneUptime without cloning the repository or installing Node.js on the host, download the standalone `compose.quickstart.yml` file, with the probe's seccomp profile beside it, and start it in that folder:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

On first boot, `init-secrets` generates random 256-bit secrets into persisted Docker volumes so restarts reuse them automatically, and ClickHouse configuration is embedded directly inside the Compose file. The `browser-runner` service runs your synthetic monitors' browsers locked down as in the full install, with the seccomp profile in `compose.quickstart.seccomp.json`: keep it in the same folder, or the start stops before it changes anything.

To set a custom `HOST`, HTTPS, ports, email, or your own secrets, place a standard `.env` file beside `compose.quickstart.yml` and run `docker compose -f compose.quickstart.yml up -d` again. Every setting [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) has for the app, the ingress, the probe and the runner works there, with the same default as in the full install. Put a value with a `$` or a `#` in it in single quotes, such as `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: without them, Compose reads the `$` as the start of a variable and the `#` as the start of a comment.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

When something does not work, run the quickstart's doctor beside `compose.quickstart.yml`. It runs on OneUptime's own image, on the quickstart's network, so it needs neither the repository nor Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL and ClickHouse answer (and Valkey, when `.env` names one) and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Run the standalone quickstart on Unraid with Compose Manager
Install Compose Manager (or Compose Manager Plus) from Unraid's Apps tab, then create persistent folders on an SSD or cache-backed `appdata` share so PostgreSQL, ClickHouse and the generated secrets stay outside `docker.img`:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

In Unraid, open Docker, click Add Stack and name the stack `oneuptime`. Paste `https://oneuptime.com/compose.quickstart.yml` into the Compose tab and replace the `volumes:` block at the bottom with this one: the data and the secrets go to those folders, and the other volumes stay in `docker.img`:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

The stack also needs `compose.quickstart.seccomp.json`, the security profile of the probe's browsers, beside its Compose file: without it nothing starts. Download it into the stack's folder in Unraid's terminal (this is the folder of a stack named `oneuptime`; if you chose another name or folder, use that one):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraid's WebGUI holds ports 80 and 443, so move OneUptime to other ports in the ENV tab and set `HOST` to your Unraid address and port (or put your reverse proxy in front with `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

In `compose.quickstart.yml`, `probe-1` reaches `ingress` over the internal `oneuptime` bridge network, so moving the host ports does not disconnect the bundled probe. Click Compose Up and open `http://192.168.1.50:8080`.
:::

### Full repository install

:::steps
### Clone the release branch

The `release` branch holds the files for the latest release.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Create config.env

All of OneUptime's settings live in `config.env`. Start from the example:

```bash
cp config.example.env config.env
```

`config.env` will hold every password and key of your install. `npm start` makes it readable and writable by you alone (mode `600`) before it writes them, and warns about a `config.env` that other users of the server can read. See [Keep secrets in your secret store](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store).

`config.example.env` lists the settings most installs change. Every other setting OneUptime's server reads works in `config.env` too, such as `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` for the sign-in rate limit: `npm start` passes it to OneUptime, and a setting you do not set keeps its default.

The [Settings Reference](/docs/self-hosted/settings-reference) lists every setting, with its default and the Helm chart's value that sets it.

`npm start` warns about a name in `config.env` that no part of OneUptime reads, and names the setting you probably meant:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

It is only a warning: OneUptime starts. `npm run doctor` says the same, with the fix. The probes and the runner Docker Compose starts take their own `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` and `GLOBAL_RUNNER_...` settings; to give one of them another setting, add it to that service's `environment` in a `docker-compose.override.yml`.

### Set the host name

Open `config.env` and set `HOST` to the domain name or IP address people will use to reach OneUptime, without `http://`. Keep `localhost` only to try OneUptime on your own computer. An IPv6 address goes in brackets, with any port after them, as in a web address: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Start OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Before the first start, replace the placeholder secrets yourself, as [Generate random secrets](#generate-random-secrets) shows: only `npm start` does that for you.

A plain `docker compose` reads `.env`, not `config.env`. To run it without `WithConfig.sh`, link the one to the other once: `ln -s config.env .env`. It still does not add the low-RAM overlay (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), and it prefers variables your shell exports to those in `.env`. When you rely on either, use `npm start` or `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

`npm start` checks the server first: Docker, memory, disk space, the ports OneUptime uses and `HOST`. It stops on anything that would keep OneUptime from working, and says what to change. Then it gives every placeholder secret in `config.env` its own random value, starts OneUptime and waits for every part to answer. The first start takes several minutes, while Docker downloads the images and OneUptime creates its databases. It ends with **OneUptime is up!** and the address to open.

### Create the first account

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. The first account on a new instance becomes its master admin, who can open the Admin Dashboard at `/admin`. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

Anyone who can reach the page can sign up after you. To stop that, open the Admin Dashboard, go to **Settings > Authentication** and turn off **Let people sign up**. People you invite to a project can still create their account. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

Then finish setting up the server at `/admin/setup`, where email, SMS and calls are set up and tested: see [Finish setting up the server](/docs/installation/self-hosting-guide#finish-setting-up-the-server).
:::

### Generate random secrets

`config.example.env` ships every secret as a placeholder that is public on GitHub. `npm start` gives each one its own random value before it starts anything, and names the settings it filled in:

| Setting | What it protects |
| --- | --- |
| `ONEUPTIME_SECRET` | Calls between OneUptime's own services. |
| `ENCRYPTION_SECRET` | The secrets OneUptime stores, such as integration tokens and SMTP passwords, and the sign-in tokens it issues. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | The three datastores. |
| `REGISTER_PROBE_KEY` | Registering probes with your instance. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | The global probes Docker Compose can run (`probe-1` runs by default). |
| `GLOBAL_RUNNER_KEY` | The bundled global Runner, which runs every project's JavaScript steps and AI code fixes. |
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

With the Docker CLI, make `config.env` yours alone and replace the placeholders yourself before the first start:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

The last command prints `0`: no placeholder is left. The loop uses GNU `sed`, which every Linux server has, and which keeps the file's mode.

## Set up HTTPS

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

If you put status pages or dashboards on custom domains, letting OneUptime handle TLS is the simpler setup: the ingress orders and serves those domains' certificates itself.

With `HTTP_PROTOCOL=https`, OneUptime builds HTTPS links, keeps sign-in cookies on HTTPS and tells browsers to reach your `HOST` over HTTPS only. A browser keeps to that for a year, on every port of that name, so if `HOST` ever has to answer over plain HTTP again, set `HSTS_MAX_AGE_SECONDS=0` in `config.env` a while before: browsers forget the rule at their next visit.

### Let OneUptime get a certificate

:::steps
#### Point your domain at the server

Create a DNS `A` record (or `AAAA` for IPv6) for your domain, with the server's public IP address as its value. With an `AAAA` record, also turn on IPv6 for OneUptime: see [Visitor addresses](#visitor-addresses).

#### Turn on certificate provisioning

Set these values in `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` has to be a domain name: OneUptime cannot get a certificate for an IP address or for `localhost`. With `LETS_ENCRYPT_ACCOUNT_KEY` left empty, OneUptime makes its Let's Encrypt account key itself and keeps it in its database, encrypted with `ENCRYPTION_SECRET`, so a backup of the database keeps it too: `npm start` writes no key into `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` receives Let's Encrypt renewal notices.

#### Restart with the new settings

```bash
npm start
```

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. OneUptime orders the certificate when it starts and then checks it every hour, renewing it when fewer than 30 days are left. Until the first certificate arrives, usually within a few minutes, the ingress serves a temporary self-signed one and your browser warns you.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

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

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new certificate settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance and see your certificate

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts the `certs` folder beside `compose.quickstart.yml` in its ingress the same way: copy the files there, put the same lines in its `.env`, and run `docker compose -f compose.quickstart.yml up -d`. When the folder is not there, Docker makes it as the quickstart starts, owned by root on Linux: make it yourself first, with `mkdir certs`, to copy files into it without `sudo`. The quickstart has no `npm start` to check the files: when its ingress does not serve them, `docker compose -f compose.quickstart.yml logs ingress` says why.

### Use your own reverse proxy

These steps run the proxy on the same server as OneUptime. If your proxy runs on another machine, skip the first step, point the proxy at port 80 of this server, and let only the proxy reach ports 80 and 443 with your cloud provider's firewall: a visitor who reaches OneUptime around the proxy can choose the address OneUptime counts them by.

:::steps
#### Move the ingress off ports 80 and 443

The proxy needs ports 80 and 443, so move the ingress to other ports, published on this server's loopback address `127.0.0.1` only, so that visitors reach OneUptime through your proxy alone:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

The last line keeps the port of OTLP over gRPC on the loopback address too, where [your proxy can reach it](#through-your-own-proxy).

The probe uses the host's network and reaches OneUptime through `http://localhost`. `npm start` moves it to the ingress's new port, `http://localhost:8080`, and says so.

#### Tell OneUptime it is behind a proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` makes the links OneUptime builds use HTTPS. `TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress, so OneUptime reads the visitor's real address for IP allowlists and rate limits. Add one for every further proxy that appends to `X-Forwarded-For`, such as a CDN or a load balancer.

#### Restart OneUptime on the new ports

```bash
npm start
```

`npm start` checks OneUptime where the ingress now listens, `127.0.0.1:8080`, and ends with **OneUptime is up!**

Only this server reaches the ingress now. The ingress routes requests by host name: only `HOST` and `localhost` reach the whole application, and any other name, the address `127.0.0.1` included, is treated as a status page domain. So your proxy passes on `HOST`, the name the browser asked for, the probe calls `http://localhost:8080`, and the check that ends `npm start`, like `npm run doctor`, connects to `127.0.0.1:8080` with the host name `localhost:8080`.

#### Configure the proxy

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy gets and renews the certificate itself, redirects HTTP to HTTPS and passes WebSocket connections through. Reload Caddy after you change the file, for example with `sudo systemctl reload caddy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Check the file and reload Nginx with `sudo nginx -t && sudo systemctl reload nginx`.

On Red Hat Enterprise Linux, systems built from it such as Rocky Linux and AlmaLinux, and Fedora, SELinux does not let Nginx connect to OneUptime, and visitors get **502 Bad Gateway** until you run `sudo setsebool -P httpd_can_network_connect on`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

Docker labels on OneUptime's ingress can take the place of the dynamic file. For them, name Docker as the provider in the static configuration in place of `file`, and mount `/var/run/docker.sock` into Traefik when it runs in a container:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Create `docker-compose.override.yml` next to `docker-compose.yml`, or add this to the one you have; `npm start` and `npm run update` read it:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

Then run `npm start`. The entry points, the certificate resolver and the read timeout stay in the static configuration, as labels cannot set them. `7849` is the port on which the ingress takes HTTP inside its container.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` takes visitors over IPv6 and IPv4. HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. `upgrade=websocket` needs Apache 2.4.47 or later. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

On Red Hat Enterprise Linux, systems built from it such as Rocky Linux and AlmaLinux, and Fedora, SELinux does not let Apache connect to OneUptime, and visitors get **503 Service Unavailable** until you run `sudo setsebool -P httpd_can_network_connect on`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### Open your instance through the proxy

Open `https://oneuptime.example.com`. You should see the OneUptime sign-in page, served with your proxy's certificate.
:::

> [!NOTE]
> OpenTelemetry reaches OneUptime through your proxy too: over HTTP at `/otlp`, and over gRPC, as [Through your own proxy](#through-your-own-proxy) says.

### Let probes, agents and the CLI through a firewall

A web application firewall in front of OneUptime, such as Cloudflare's or AWS WAF, can turn away requests that do not come from a browser. OneUptime's programs name themselves in the `User-Agent` header of every request, so you can write a rule that lets them through:

| Program | `User-Agent` |
| --- | --- |
| [Probes](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agents on your [servers](/docs/monitor/server-monitor), [Docker hosts](/docs/telemetry/docker-host) and [Kubernetes clusters](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| The Kubernetes AI agent | `oneuptime-kubernetes-ai-agent/19.0.0` |
| The other [infrastructure AI agents](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| The [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| The [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Match each name up to its slash: the version after it changes with every release. Anyone can send these names, so let the rule skip only the checks for bots and browsers; OneUptime checks each program's key itself. OpenTelemetry Collectors and SDKs send names of their own, and what a probe [passes on for other systems](/docs/probe/incoming-request-ingress) keeps the `User-Agent` of its sender.

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **More fields**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS, so exporters send to `oneuptime.example.com:443` over TLS, without `insecure: true`. Set up as [Use your own reverse proxy](#use-your-own-reverse-proxy) shows, Caddy, Traefik, HAProxy and Apache pass gRPC on with everything else. By default Nginx does not pass trailers on, and gRPC says in them whether OneUptime took the telemetry, so its configuration sends gRPC to port 4317, as HTTP/2 without TLS.

Any other proxy has to take HTTP/2 from the exporters, and either pass trailers on or send the paths that begin with `/opentelemetry.proto.collector.` to port 4317 too. With the proxy on another machine, that is port 4317 of this server rather than `127.0.0.1:4317`: let only the proxy reach it.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## Visitor addresses

OneUptime counts each visitor by the address they connect from: the sign-in limits, the other limits per address, and the IP allowlists of status pages and dashboards all read it. Three setups need a setting for that address to be the visitor's own:

| Setup | Setting |
| --- | --- |
| People reach OneUptime over IPv6, for example through an `AAAA` record | IPv6 on OneUptime's network, in `docker-compose.override.yml` |
| Your own reverse proxy is in front of OneUptime | `TRUSTED_PROXY_HOPS=2`, with the ingress published on `127.0.0.1` (see [Use your own reverse proxy](#use-your-own-reverse-proxy)) |
| A load balancer that ends each connection itself is in front: DigitalOcean's, Hetzner's, a Linode NodeBalancer, an AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, with the load balancer's addresses (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)) |

Without IPv6 on OneUptime's network, Docker passes every visitor who comes over IPv6 on to OneUptime from one address of its own, and OneUptime counts all of them as one visitor: one person's failed sign-ins can lock out the others. Turning IPv6 on needs Docker Engine 27 or later (`docker version` shows yours).

:::steps
### Turn on IPv6

Create `docker-compose.override.yml` next to `docker-compose.yml`, or add this to the one you have; `npm start` and `npm run update` read it:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Restart OneUptime

```bash
npm stop
npm start
```

OneUptime stops, and starts again with IPv6 on its network. Your data is kept. Docker cannot remove a network that a container of your own is still attached to, such as a reverse proxy: disconnect it from OneUptime's network first, and connect it again afterwards. If `npm start` stops with `has active endpoints`, disconnect it, then run `npm stop` and `npm start` again.

### Check the network

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

It prints `"EnableIPv6": true,`.
:::

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, LLM providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime with the proxy

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime with your certificate authority

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, LLM providers, Let's Encrypt or [your own ACME server](#order-certificates-from-another-acme-server-or-over-dns), and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts it the same way in its app, ingress, probe, global Runner and doctor: name it in its `.env`, from the folder `compose.quickstart.yml` is in, such as `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, then run `docker compose -f compose.quickstart.yml up -d`. It has no `npm start` to check the file: when the file is not there, the start stops before it replaces any container.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## Production checklist

Docker Compose runs one copy of every service on one server, which suits small teams and homelabs. Before you rely on it, work through this list.

| Area | What to do |
| --- | --- |
| **Secrets** | No value in `config.env` is still a `please-change-this-to-random-value` placeholder. See [Generate random secrets](#generate-random-secrets), and [Change the database password](#change-the-database-password) for an installation that started with the placeholder `DATABASE_PASSWORD`. Only you can read `config.env`: `npm run doctor` says when other users of the server can, and `npm run doctor -- --fix` changes that. See [Keep secrets in your secret store](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store). |
| **HTTPS** | People reach OneUptime over HTTPS and `HTTP_PROTOCOL=https` is set. See [Set up HTTPS](#set-up-https). |
| **Sign-ups** | Once your team has accounts, turn off **Let people sign up** under **Settings > Authentication** in the Admin Dashboard. |
| **Sign-in links** | The sign-in page offers to email people a link that signs them in, which needs a mail server. If you do not want that, turn off **Let people sign in with an emailed link** under **Settings > Authentication** in the Admin Dashboard. See [Sign in with an emailed link](/docs/introduction/your-account#sign-in-with-an-emailed-link). |
| **Firewall** | Only ports 80 and 443 (and SSH) are open to the internet. OneUptime publishes PostgreSQL's port 5400 on `127.0.0.1` only. Close any other port you publish with your cloud provider's firewall: `ufw` rules do not apply to ports Docker publishes. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **Visitor addresses** | The **OneUptime Health** page of the Admin Dashboard does not say that several people sign in from one address. See [Visitor addresses](#visitor-addresses). |
| **Backups** | PostgreSQL is backed up every day and the copies leave the server. See [Back up and restore](#back-up-and-restore). A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **Email** | A mail server is set up under **Settings > Notifications > Emails** in the Admin Dashboard, so OneUptime can send invitations and notifications. See [SMTP](/docs/emails/smtp). |
| **Disk** | Free space is watched. ClickHouse grows with the telemetry you keep (see [Sizing & Capacity Planning](/docs/installation/sizing)); each container's log is capped at 50 MB (3 rotated files). Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **Updates** | OneUptime is updated at least once a week. Releases ship often. See [Update OneUptime](#update-oneuptime). |
| **Outside watch** | Someone outside OneUptime hears when it stops. See [Watch OneUptime from outside](#watch-oneuptime-from-outside). |
| **Own metrics** | OneUptime sends its own metrics, traces and logs to something outside it that alerts on them. See [Monitor OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **High availability** | If you need it, move to the [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) on Kubernetes. See [Move OneUptime](/docs/installation/move). |

### Change the database password

PostgreSQL keeps the password it was created with, so changing `DATABASE_PASSWORD` in `config.env` alone locks OneUptime out of its database. To give an installation that started with the placeholder a password of its own, change it in PostgreSQL and in `config.env` together, then start OneUptime again:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

If you set `DATABASE_BACKUP_PASSWORD` and `DATABASE_RESTORE_PASSWORD`, give them the new value too.

## Back up and restore

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### Give the backup script the database password

Leave `DATABASE_BACKUP_PASSWORD` empty in `config.env` to reuse `DATABASE_PASSWORD` automatically (or set a dedicated backup user password if PostgreSQL runs externally).

### Run the backup

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`, or the file `ENCRYPTION_SECRET_FILE` names) separately. Run it as the user who owns `config.env`, or as root: nobody else can read a private `config.env`.

Each run tells OneUptime how it went, so Server Setup in the Admin Dashboard shows when the last backup finished, and says so when a backup failed or the last one is more than a week old. A run whose dump failed says so and ends with an error, so a cron job can tell.

A backup that fails, or none made for a week, is something to fix in OneUptime Health, and master admins are told by their [Outage Notifications](/docs/emails/email-providers#be-told-when-email-or-the-probes-stop), and once more when backups work again.

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### Copy the backups off the server

A backup on the same disk as the database does not survive the loss of that disk.

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. The ClickHouse export that `--with-clickhouse` writes, described below, is copied with its dump: each of its files is checked to be its size here, and it is deleted there with the dump. A native ClickHouse backup to `File(...)` is not copied: it stays in the `oneuptime_clickhouse` volume, on this server. To have it off the server too, write it to `S3(...)`, or use `--with-clickhouse`.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only. A ClickHouse export not copied whole is a failed copy too, and what of it was copied is deleted there. When the ClickHouse part is a native backup to `File(...)`, Server Setup says the backup was copied off the server, except its ClickHouse part.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
:::

Only the server itself reaches PostgreSQL: it answers on port 5400 of `127.0.0.1`. To back it up from another machine, open an SSH tunnel from that machine, then connect to its own port 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Publish PostgreSQL on a private network address
If a tool on your private network has to reach PostgreSQL without a tunnel, publish it on the server's address in that network too, on a port of its own. Create `docker-compose.override.yml` next to `docker-compose.yml`; `npm start` and `npm run update` read it:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Put the server's own private address in place of `10.0.0.5`, never a public one, and first give PostgreSQL a password of its own (see [Change the database password](#change-the-database-password)). Then run `npm start`, and PostgreSQL also answers on port 5401 of that address.
:::

ClickHouse keeps your telemetry in the `oneuptime_clickhouse` Docker volume. To back up ClickHouse alongside PostgreSQL:

- **Small instances**: pass `--with-clickhouse` (`npm run backup -- --with-clickhouse`, or set `BACKUP_CLICKHOUSE=true` in `config.env`) to export each ClickHouse table to `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Large telemetry volumes (native `BACKUP DATABASE`)**: set `CLICKHOUSE_BACKUP_DESTINATION` in `config.env` to where ClickHouse writes the backup, and run `npm run backup -- --clickhouse-native-backup` (or set `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` keeps it in the `oneuptime_clickhouse` volume, with nothing to set up; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` keeps it off the server. ClickHouse writes it compressed, without streaming rows through the script.

`--with-clickhouse` saves each table that holds rows once, not the tables and views over them, which OneUptime makes again itself. It writes the rows uncompressed, and a run is refused when the folder has no room for them. Neither way saves Security Events' address and user vaults, which keep who an address or a user was for 30 days only.

In a native backup's destination, `{BACKUP}` becomes the dump's name, which gives each backup a place of its own: ClickHouse writes over no backup, and a destination with `{DAY}` fails a month on, when that day's backup is there already. A `File(...)` backup needs room on ClickHouse's disk, and a run is refused when there is too little; it is deleted with its dump. One in S3 stays until the bucket's own lifecycle rules delete it. The keys are never on a command line, or in what the backup prints.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

To restore ClickHouse with PostgreSQL, run `npm run restore -- --with-clickhouse`. It restores the export into a new ClickHouse database, and only then puts that in the place of OneUptime's, which it keeps as `oneuptime_old_<time>`, without its materialized views. If a step fails, ClickHouse's database stays as it was. Once you are happy with the restored data, drop the old one with the command the restore prints at the end.

To restore a native backup instead, run `npm run restore -- --clickhouse-native-restore`: it is restored the same way. The backup writes where it went, without its keys, beside the dump in `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, so one in S3 is restored with the keys in `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` restores it too when the backup has no export. To restore one from somewhere else, name it: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again. A backup made while `ENCRYPTION_SECRET` was being rotated needs both of that rotation's keys, as the installation that made it had them: the new one as `ENCRYPTION_SECRET`, and the one it replaced as `ENCRYPTION_SECRET_PREVIOUS`.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version on a backup it made, run `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: it checks out that version and puts the backup in the database's place before it starts it, as [Going back on Docker Compose](/docs/installation/upgrading#going-back-on-docker-compose) describes. `npm run rollback` goes back as far as 14.0.94: for an older version, check out its tag and set `APP_TAG` to it, as that section says, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## Run only what you need

Many servers run OneUptime for one job, such as watching websites and publishing a status page. A master admin can switch off the products nobody uses, for every project on the server at once, under **Settings > Products** in the Admin Dashboard.

- **Presets** set every switch in one click: **Monitoring and status pages** keeps Monitors, Incidents, On-Call, Status Pages and Scheduled Maintenance; **Incident response** adds Alerts, SLOs, Workflows and Runbooks; **Everything** keeps every product. **Choose products one by one** switches a single product. Users, Teams and Project Settings are always on.
- A product that is off is gone from every project's **Products** menu, from Home and from Search, and **Project Settings > Products** shows it as switched off. A link to one of its pages says the product is switched off on this server and who can switch it on.
- The API, workflows and the Slack, Microsoft Teams, Mattermost and Matrix apps refuse to create, change or delete the product's records, and Ask AI leaves it out. Reading still works, because products that stay on show records of others: an incident names its monitors.
- OneUptime AI starts no work on the product: no investigation, postmortem draft, fix, code fix or insight. While Runbooks is off, a runbook still runs by its own schedule, webhook and rules, and nothing else starts one: not a person, auto-remediation, OneUptime AI, a security playbook or a workflow.
- Nothing is deleted, and what already runs keeps running: monitors keep checking, published status pages stay up, and telemetry keeps arriving unless you also stop ingestion. A product switched on again comes back as it was.

To set the products as code, set `SERVER_PRODUCTS` in `config.env` (Helm: `products.onThisServer`) to `everything`, `monitoring-and-status-pages`, `incident-response`, or the products to keep on by key, such as `monitors,incidents,on-call,status-pages`. It is a starting value: once an admin saves **Settings > Products**, what they saved applies.

### The Monitoring and status pages profile

For a server that only watches websites and APIs and publishes status pages, set these in `config.env`, then run `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Setting | What it does |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Every project offers Monitors, Incidents, On-Call, Status Pages and Scheduled Maintenance. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime keeps none of the logs, metrics, traces or profiles it is sent. The SNMP traps probes forward are not kept as logs either, but still raise incidents and alerts through the monitors that watch for them. Logs, Metrics, Traces, Profiles and Exceptions show as off. |
| `GLOBAL_RUNNER_REPLICAS=0` | The `global-runner` service does not start. Only runbooks and OneUptime AI's code fixes use it. |
| `MQTT_INGEST_ENABLED=false` | The MQTT listeners that IoT devices send to are turned off. |

Six services still run: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` and `clickhouse`. ClickHouse stays, because monitors keep their results and logs in it. On Kubernetes, set `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` and `globalRunner.enabled: false` in the Helm values.

**What it needs.** Measured on release 18.3.0 with Docker Compose, each service held to the same 4 CPU cores, as on a 4-core server. Memory is what `docker stats` reports, the mean of five readings 30 seconds apart:

| Service | At rest | With 100 monitors |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Total | 1,964 MiB | 2,006 MiB |

At rest is 10 minutes after OneUptime is up, with no monitors. With 100 monitors is 30 minutes after adding 100 Website monitors that check every minute and a public status page that shows them. While OneUptime starts, the services use more for a minute or two: up to 3,639 MiB together. At rest, none of them used more than a tenth of a CPU core.

After those 30 minutes, PostgreSQL's data took 189 MiB and ClickHouse's 322 MiB, nearly all of it ClickHouse's own logs: the monitors' checks took under 2 MiB.

So this profile runs on a server with 4 CPU cores and 6 GB of memory, with room for the system, Docker and an update. nginx in `ingress` starts one worker per core, so on a server with more cores it uses more: about 655 MiB on 32 cores.

With its default settings, one probe checks up to 50 monitors at once: 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) of 10 monitors each (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). It asks for more as soon as it has room, so it is not limited to 50 monitors a minute: measured with 252 Website, API and Port monitors that check every minute, it checked each of them every minute. The measurement above kept these defaults: the probe checked each of the 100 monitors every minute. A probe that falls behind says so on OneUptime Health in the Admin Dashboard: raise either setting in `config.env` so it checks more at once.

## Memory limits

On a server where Docker has less than 16 GB of memory, `npm start` gives ClickHouse, Valkey and `probe-1` a memory limit of their own and writes it into `config.env`. OneUptime's own services run no Node.js any more and have no limit to set: `npm start` keeps a share of the memory for each instead, as much as its Node.js heap had. A busy moment then makes one service work within its own limit, instead of running the whole server out of memory. With PostgreSQL's shared buffers and the shares kept, the limits come to about four fifths of the memory, and `npm start` prints what it set.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` and `browser-runner`, each: the probe, and its synthetic checks' browsers | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` is 2048 MB on every server it is set on: room in `browser-runner` for one synthetic check of up to 1.5 GiB, so `probe-1` runs its synthetic checks one at a time, and the log of `browser-runner` says so when it starts. It is not part of the four fifths, as a check's browser, usually 600 to 900 MiB, takes its memory only while the check runs. While `config.env` sets `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` or `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` gives `probe-1` no limit, and says so at every start: a `config.env` from release 18.3.0 or earlier sets them to `4` and `1610612736`, four checks at once of up to 1.5 GiB each, which 2048 MB cannot hold. Empty both to have the limit set.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

ClickHouse refuses a query that would take more than its limit, and a full Valkey refuses writes, which the senders of telemetry retry. A `config.env` from before 19.0.0 may still hold the Node.js heaps `npm start` wrote, such as `APP_NODE_MAX_HEAP_MB`: `npm start` empties each one that still has the value it wrote, as nothing reads them any more, and the server names one you set yourself.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and keeps a share for each replica of the overlay's `worker`, `critical-worker` and `telemetry-writer` services. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. The overlay starts that Valkey only while `COMPOSE_PROFILES` names a profile, any profile: with the overlay alone, `npm start` counts none and leaves the 4 GB to ClickHouse. So the services' shares are smaller, and ClickHouse takes what is left of 85% of the memory. No service is kept more than 8096 MB.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` and `browser-runner`, each: the probe, and its synthetic checks' browsers | 1/8 | 2048 MB |

On a 16 GB server with every tier at its two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

## Low-RAM and scale profiles

Two Compose overlay files ship alongside `docker-compose.yml` to size OneUptime for constrained hosts or multi-core servers without editing the base file.

### Low-RAM overlay (4–8 GB servers)

Layer `docker-compose.low-ram.yml` to cap container memory, tune PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), cap Valkey (`VALKEY_MAX_MEMORY=256mb`) and ClickHouse mark caches (`64 MiB` / `32 MiB`), disable telemetry ingestion, and skip `global-runner`:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

The overlay holds `ingress` to 512 MiB, and nginx in it to two workers instead of one per core, so it needs no more memory on a server with more cores. For another number, set `NGINX_WORKER_PROCESSES` in `config.env` and run the command above again: each worker takes about 7 MiB, and with four, `ingress` used 359 MiB on release 18.3.0.

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### Scale overlay and opt-in profiles (16+ GB servers)

Layer `docker-compose.scale.yml` to raise PostgreSQL, ClickHouse, and Valkey memory limits and optionally isolate dedicated `worker`, `critical-worker`, `telemetry-writer`, and `pgbouncer` tiers using Docker Compose profiles:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| Profile | What it adds | Matching `config.env` settings |
| --- | --- | --- |
| `worker` | Workers that run the background jobs in place of `app` (`WORKER_REPLICAS`, default `2`). | Set `DISABLE_QUEUE_WORKERS=true` so `app` only serves API/UI/ingest. |
| `critical-worker` | Workers that take on-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups alone, so a flood of telemetry cannot slow them (`CRITICAL_WORKER_REPLICAS`, default `2`). | Set `WORKER_QUEUES=-critical` so `app` and `worker` leave those queues to them. |
| `telemetry-writer` | Fixed-size ClickHouse fan-in writer tier (`TELEMETRY_WRITER_REPLICAS`, default `2`). | Set `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer transaction connection pooler on internal port `6432`. | Set `DATABASE_HOST=pgbouncer` and `DATABASE_PORT=6432`. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run, and `WORKER_QUEUES=-critical` with no `critical-worker` service would leave paging to nobody. When a tier runs on another server, such as workers that take their jobs from this server's PostgreSQL, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

The `worker` containers start only the queue workers (`APP_ROLE=worker`), and the `telemetry-writer` containers only the telemetry endpoints (`APP_ROLE=telemetry-writer`): neither serves the API, the UI or the docs, nor listens for OTLP over gRPC or MQTT. To have one start the API, UI and docs as well, set `WORKER_APP_ROLE=all` or `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`. The `critical-worker` containers start the critical queues' workers alone (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), whatever `WORKER_QUEUES` in `config.env` gives the others.

With the overlay, `npm start` sizes the memory limits to the server, and keeps a share of the memory for each `worker`, `critical-worker` and `telemetry-writer`, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

With the `pgbouncer` profile, PostgreSQL sees only the connections PgBouncer's pool opens: at most `PGBOUNCER_DEFAULT_POOL_SIZE` (200 by default), capped by `PGBOUNCER_MAX_DB_CONNECTIONS`. Once they are all in use, statements wait in PgBouncer and, after `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 seconds), are refused. **Health > Capacity** reads PgBouncer's pool: once a statement has waited a second in it, or statements wait at two reads a second apart, **PostgreSQL connections** is near its limit and the master admins get an email. A pool that is full with nothing waiting is healthy. Raise `PGBOUNCER_DEFAULT_POOL_SIZE` in `config.env`, within `PGBOUNCER_MAX_DB_CONNECTIONS` (450 by default) and `POSTGRES_MAX_CONNECTIONS` (500 by default), raising those too when it needs more, and run `npm start`. Or give PostgreSQL more CPU, so each statement holds its connection for less time. Besides the pool's connections, PostgreSQL has one for each server that runs background jobs, which hears of new jobs on it.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

To know whether a server needs the overlay, open **Admin Dashboard → OneUptime Health → Capacity**. **Capacity plan** says whether anything on the server is short: a limit is nearly reached, or telemetry is refused. Once something is, it prints the `config.env` lines that run the `medium` profile's tiers, merged with the files and profiles `config.env` already names, then `npm start`.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## Run everyday operations

`./oneuptime`, in the folder OneUptime is installed in, runs the everyday operations of a Docker Compose installation. Each one acts on this installation's Compose project only: no command stops or removes the containers, images or volumes of anything else on the server.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` and `restart` need only Docker, so they work on a server without Node.js or npm. The other commands run the same scripts as `npm start`, `npm run update` and the rest, with Node.js and without npm, except `upgrade`, which needs npm as `npm run upgrade` does. The npm scripts still work. Give `npm run logs` the service after `--`, as in `npm run logs -- app`: npm warns that `--services=app` will stop working. When `./oneuptime doctor` runs the doctor, its fixes name `./oneuptime` commands.

### Change the address, HTTPS or products

The installer asks for the address people open OneUptime at, how they connect over HTTPS and which products it runs, but only on a new server. `./oneuptime configure` asks the same questions on an installation you already have. Each question shows the current value from `config.env`, which you keep by pressing Enter. It changes only the settings you changed, then starts OneUptime with them. Docker Compose recreates only the containers whose settings changed.

```bash
./oneuptime configure
```

To give the answers without being asked, as in a script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` takes `http`, `letsencrypt` or `proxy` (your own reverse proxy). `--products` takes `everything`, `monitoring-and-status-pages` or `incident-response`. Add `--no-restart` to change `config.env` without starting OneUptime.

To read or change one setting, then start OneUptime with it:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` says which services read the setting, which `./oneuptime start` recreates with it. It refuses a name that no part of OneUptime reads, and names the setting you probably meant.

### Start OneUptime when the server boots

```bash
./oneuptime enable-boot
```

This makes systemd start Docker when the server boots. Docker then starts OneUptime's containers again.

## Update OneUptime

Back up first, then run:

```bash
git checkout release
npm run update
```

`npm run update` adds any new settings from `config.example.env` to your `config.env` (your own values stay), pulls the new images and starts the new release. Like `npm start`, it ends with **OneUptime is up!**

The new settings go at the end of `config.env`, under a line that names the release, each with the comment from `config.example.env` that explains it, and `npm run update` prints their names. A setting no release reads any more stays where it is: `npm run update` names it, so you can delete its line.

The release that runs goes on serving while the new one starts. First the new release's database migrations run, in a container of their own. Most take seconds. One that builds an index on a large table, or waits for a lock, can take many minutes. Let it finish: stopping it rolls the migration back, and the next `npm start` runs it again. Then the new app starts beside the old one, and takes over once it is ready. OneUptime does not answer for about two seconds in between, while Docker replaces `ingress`. If the new app does not get ready, the old one goes on serving, and `npm run update` stops and says why, with the last lines of its log.

Docker gives the old app a minute to stop. The app uses it to finish the background jobs it is running and to save the data it holds. A job still running near the end of that minute is stopped, and the queue starts it again after a few minutes.

The second app needs 512 MB of free memory for about a minute. With less, `npm start` says so, the old app stops first, and OneUptime does not answer until the new one is ready. The migrations then run as the new app starts, and Docker gives it 20 minutes. If they take longer, `npm run update` stops with `dependency failed to start`, and `npm run doctor` names the migration that still runs. When it is done, run `npm start` to start the rest.

Before it pulls, `npm run update` checks that the disk where Docker keeps its images has room for the new ones: about as much as the OneUptime images that run now take, and 2 GB for the databases besides. With less, it stops before it changes anything and says how much to free; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` updates anyway. Once the new release is up, it removes the images of earlier releases that no container uses, so they do not fill the disk update after update. It removes only OneUptime's images left with no tag and the ones this installation ran, never an image a container uses, and never a volume. An image with a tag stays while another installation on the server may still need it, such as a stopped staging copy: it is named, with the `docker image rm` that removes it once nothing needs it. To keep them, run `npm run update -- --keep-old-images` or set `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` removes them whenever you run it.

`npm run update` also checks what the pull needs before it changes anything, as `npm start` does: it warns when this server sends through a proxy and the Docker daemon has none, and stops at an `IMAGE_REGISTRY` that Docker Compose refuses. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` skips these checks. When the pull fails, Docker says why, and `npm run update` says where that leaves you: the release that ran still runs, and this folder's files and `config.env` are the new release's. Once Docker can pull, run `npm run update` again.

Before it changes anything, `npm run update` asks whether to run `npm run backup`. With the Enterprise Edition's backups set up and scheduled backups on, it has the app that runs back PostgreSQL up instead, when the new release has database migrations to run, and waits for that backup: when it fails, the update stops with its error and changes nothing. With `npm run backup` scheduled every night and nobody at the terminal to answer, as in a cron job, it runs `npm run backup` first, unless the new release has no migration to run. `ONEUPTIME_SKIP_BACKUP=true npm run update` takes no backup at all, and `SKIP_PRE_UPGRADE_BACKUP=true npm run update` none of the Enterprise Edition's.

`npm run upgrade` does all of this, and more: it stops before it changes anything when `npm run doctor` finds something to fix, and says afterwards what came and what went. See [Upgrade with one command](/docs/installation/upgrading#upgrade-with-one-command).

Moving to a new major version (13 to 14, for example) can need more: read [Upgrading OneUptime](/docs/installation/upgrading) before you start.

`APP_TAG=release` in `config.env` always pulls the latest release of the Community Edition. To stay on one version, set `APP_TAG` to its number, such as `14.0.22`. For the Enterprise Edition, the tags are `enterprise-release` and `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

On a server with no internet access, `npm run update` takes the release from a bundle that `air-gap.sh` saved on a machine that reaches GitHub and Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` checks it, loads its images and moves the files to it, with no `docker compose pull`. When `npm run update` cannot reach GitHub and has no bundle, it says so and changes nothing. `IMAGE_REGISTRY` in `config.env` pulls every image from your own registry instead of Docker Hub. See [Docker Compose without internet access](/docs/installation/air-gapped#docker-compose).

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

## Uninstall OneUptime

Stop OneUptime and remove its containers and network:

```bash
npm run down
```

Your data stays in the `oneuptime_postgres` and `oneuptime_clickhouse` volumes, and the `oneuptime` folder keeps `config.env` and your backups. To delete the data as well:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Then delete the `oneuptime` folder.

> [!CAUTION]
> `--volumes` deletes every monitor, incident, user and all telemetry for good. Back up first if you might need any of it.

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

## Run the standalone quickstart

These steps are for the [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs). Run them in the folder that holds `compose.quickstart.yml`. To stop it, run `docker compose -f compose.quickstart.yml down`: its data stays in its volumes, unless you add `--volumes`, which deletes it for good.

### Update the quickstart

Back up first. Then download both files again into the same folder, where your `.env` stays, fetch the new images and start them:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Download the file each time: it carries each release's settings and their defaults, which the new images need. Before you move to a new major version, read [Upgrading OneUptime](/docs/installation/upgrading).

The new file also brings each default that changed, for every setting your `.env` leaves out, without the warnings `npm run update` gives first: [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists them. If your `.env` points the quickstart at a PostgreSQL of yours over TLS, OneUptime checks the database's certificate from the release after 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` is `true`), and does not connect when it does not pass. Before you update, put the CA that signed it in `DATABASE_SSL_CA` in `.env`, unless a public CA did, or set `DATABASE_SSL_REJECT_UNAUTHORIZED=false` there to connect without checking it, as before.

The new release's database migrations run as the app starts: `up -d` waits up to 20 minutes for them, and starts `ingress`, `probe-1` and `global-runner` once the app is ready. If it stops with `dependency failed to start` while `docker compose -f compose.quickstart.yml logs app` still says `Still applying`, let the migration finish, then run `docker compose -f compose.quickstart.yml up -d` again.

Up to 18.7, the quickstart ran a Valkey, which held queued jobs and the workflow approvals nobody had answered yet. The new release needs none. When you update from there, it takes over by itself what the old Valkey still holds, and `up -d` leaves that container running for it. An hour later, remove the container:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

To run a Valkey with the quickstart all the same, set `COMPOSE_PROFILES=ha` and `VALKEY_HOST=valkey` in `.env`, or `COMPOSE_PROFILES=clamav,ha` if you run ClamAV too. It keeps nothing on disk, so when it restarts, the counters of the rate limits begin anew. Set `VALKEY_APPEND_ONLY=yes` there as well to keep them, in its `valkey` volume. The bundled ClamAV starts only when `.env` has `COMPOSE_PROFILES=clamav`, and OneUptime scans uploads with it once `CLAMAV_HOST=clamav` is there too.

The new file also mounts the `certs` folder beside it in the ingress, and the file `TRUSTED_CA_CERTIFICATES_FILE` names in the app, the ingress, the probe, the global Runner and the doctor, as the full install does: your own certificate and your own certificate authority work from `.env`. Docker makes the `certs` folder, empty, when it is not there. If your `.env` already sets `TRUSTED_CA_CERTIFICATES_FILE`, which reached no container before, put that file in place before you update: while it is not there, `up -d` stops with Docker's `bind source path does not exist` before it replaces any container.

### Back up the quickstart

PostgreSQL holds everything you configure. The quickstart keeps the keys to it in its `server-secrets` and `agent-secrets` volumes: `ENCRYPTION_SECRET`, which encrypts the passwords OneUptime stores, such as your SMTP server's, the database password and the probe's key. Back up the database and the keys together, with your `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Anyone with `oneuptime-secrets.tar` can read what the dump holds: keep both off the server, where only you can read them. The telemetry in ClickHouse is not in them. Back up every day, from cron for example, then confirm **This server is backed up** under Server Setup in the Admin Dashboard.

### Restore the quickstart

Restore into a quickstart that has never started: in a folder on another server, or in a folder of another name on this one, as Docker Compose names the volumes after the folder. Put the two files there as in [Standalone quickstart](#standalone-quickstart-no-clone-no-nodejs), with your `.env`, `oneuptime.dump` and `oneuptime-secrets.tar`, then run:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

The keys go back before PostgreSQL is created, so it is created with the old database password, and OneUptime reads what the old server encrypted, your SMTP password among it. A backup restores onto the version of OneUptime that made it, or a newer one. To restore into a quickstart that has started, first delete its data with `docker compose -f compose.quickstart.yml down --volumes`.

## Check your installation

When something does not work, run the doctor in the `oneuptime` folder:

```bash
npm run doctor
```

It lists what is wrong, worst first, each line with the exact fix, and ends with **Everything looks right.** or the number of things to fix. It checks every container and shows the last lines of the log of any that is not running, `config.env`, that `HOST` reaches this server and that a proxy in front of it passes on the host name and `X-Forwarded-Proto`, the certificate when `PROVISION_SSL` is on, and free disk. It also asks OneUptime what it sees of itself: PostgreSQL, ClickHouse and Valkey, the migrations, the queues, telemetry it accepted and then lost and the times it was not receiving in the last day, telemetry it refuses now because its buffer on disk or Valkey's memory is nearly full, whether the clocks of PostgreSQL, ClickHouse and Valkey agree with its own, the version, and the server's setup steps, such as email and probes. A check of OneUptime's that could not run is never counted as passing: one whose own read failed, such as a query that ran out of time, is marked ! with why, and while any could not run the doctor ends with how many of the server's checks found nothing and how many could not run, never **Everything looks right.** Each of those checks gets a few seconds, so OneUptime answers within the 10 the doctor waits: a database that takes connections but does not answer in time is marked ✗ as too slow, and a check that ran out of time is marked ! as one that could not run. When OneUptime does not answer the doctor at all, as when a database hangs, that is marked ✗ too, with the command that shows the app's log. Lines marked • are worth knowing but no fault, and are not counted: which products are switched off on this server, and where that was set, and the checks that could not run because a database they need does not answer. A name in `SERVER_PRODUCTS` that OneUptime does not know is marked ! as worth a look. `npm start` ends with the same checks, and says only what needs attention. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

A service that runs now may have stopped and started again in the night. When a container restarted in the last 24 hours, the doctor says how many times, when it last started and how its last run ended, with the lines it printed in the minute before. When it was killed for running out of memory, it names the setting in `config.env` that sizes its memory. A service that uses more than 90% of its container's memory limit is worth a look too, before it is killed.

OneUptime's own services - the app, the probes, the runner and the ingress - should all run one release. When they do not, such as a probe left on the image from before `npm run pull`, or a `docker-compose.override.yml` that gives one service an image of its own, the doctor lists the image, release and image ID each runs, and says whether `npm start` puts them right. It says so too when Docker Compose would start one of them on another image than it runs: one pulled since it started, or another `APP_TAG` in `config.env`.

To see the recent errors of every service as well, each with the service named:

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

It exits with `1` when something marked ✗ needs fixing, so a script can run it. The Admin Dashboard shows what OneUptime sees of itself at the top of **OneUptime Health**, and on Kubernetes `HelmChart/Public/diagnose.sh` prints it, then checks the address people open and its certificate. Each line OneUptime writes to its logs starts with the time it was written, in UTC, and its level. A line written while answering a request also carries that request's reference, the one an error message shows the person whose request failed: search the logs for it to find every line of that request.

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix, nor does `--bundle`, whose archive holds the report they do not print. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

When the monitor's project [requires a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request), or another service asks for a bearer token, set that secret as well:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Each request then carries it, as `Authorization: Bearer`, and no other address is sent it. Without a secret, or with a wrong one, such a project answers `401`, and **OneUptime Health** says so.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers, or OneUptime runs without one. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL until it answers, instead of restarting. ClickHouse and, where it uses one, Valkey have a few seconds to answer. Then it starts without them: monitors, incidents and on-call paging go on, and `/status/ready` and **OneUptime Health** name the one that is away. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not handle (a panic) ends the request or the job it happened in, and the app keeps running: the request is answered with an error, and the job is tried again like any job that failed. Only when it ends a part the app cannot do without, such as what takes the queued jobs, does the app finish what it can for up to 10 seconds and exit with code 1, and Docker starts it again. Its log has a line with `panicked at` that says where in the code the error happened. `npm run doctor -- --logs` shows it.

## Troubleshooting

Start with `npm run doctor`: it names most of the problems below, with their fixes.

When you ask for help, in a GitHub issue or at [oneuptime.com/support](https://oneuptime.com/support), attach the one archive `npm run doctor -- --bundle` writes in the `oneuptime` folder, `oneuptime-support-<host>-<UTC time>.tar.gz`. It holds what the doctor says, `docker compose ps`, each container's state from `docker inspect`, the last 1,000 lines of each service's log, `config.env` with each secret's value replaced by `[redacted]`, and the versions of OneUptime, Docker and the images; when OneUptime answers, its own support bundle and checks too. It is written while OneUptime is down as well, only you can read it, and it is sent nowhere: you attach it yourself. The logs can still name your users and what they monitor, so read it before you share it.

:::details npm start stops before it starts OneUptime
`npm start` checks the server first, and stops on anything that would keep OneUptime from working: Docker or its Compose plugin missing, Docker stopped or out of your user's reach, a port another program holds, or a `HOST` no browser can open. Each line marked ✗ says what to change. Change it, then run `npm start` again. If a check is wrong about your server, start without the checks:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker says "permission denied" when you run npm start
Your user cannot reach the Docker daemon. Add it to the `docker` group, then sign out and back in:

```bash
sudo usermod -aG docker $USER
```
:::

:::details The ingress cannot start because port 80 or 443 is in use
Another program on the server, often a web server, holds the port. `npm start` checks the ports before it starts anything, and names the container that holds one when Docker runs it. Stop that program, or move the ingress to other ports and put the program in front of OneUptime as described in [Use your own reverse proxy](#use-your-own-reverse-proxy).
:::

:::details npm start ends with "Maximum retries reached"
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

The check that ends `npm start` gave up before OneUptime answered. The first start can take longer than the check waits, while images download and the databases are created. So can an upgrade, while the database migrations run: the app's log says which one runs, every 30 seconds while one runs long, and whether it waits for a lock. Let it finish, as restarting OneUptime rolls the migration in progress back and the next start runs it again. See what is running and read the logs:

```bash
npm run ps
npm run logs
```

Once every container is running, run the check again with `npm run status-check`. It checks the ingress where `ONEUPTIME_HTTP_PORT` publishes it, address and port, such as `127.0.0.1:8080`, with the host name `localhost`, as a browser on the server would. With `PROVISION_SSL=true` it also checks `HOST` over HTTPS, where `STATUS_PAGE_HTTPS_PORT` publishes the ingress.
:::

:::details The browser says "OneUptime is not set up for this address"
You opened OneUptime at an address other than its `HOST`, such as the server's IP address while `HOST` is still `localhost`. The page shows the `HOST` line for the address you opened, with a button that copies it: put that line in `config.env`, then run `npm start`. If you opened the address in `HOST` and the page says your proxy did not pass it on, set the proxy to pass on the host name the browser asked for: Caddy does by default, Nginx with `proxy_set_header Host $host;` and Apache with `ProxyPreserveHost On`.
:::

:::details Some pages load, but live updates or uploads fail
Open OneUptime at the address in `HOST`. The ingress routes requests by host name: only `HOST` and `localhost` reach the whole application, and any other name, such as the server's IP address, is treated as a status page domain. Set `HOST` to the name people use, then run `npm start`.
:::

:::details Signing up or signing in fails with "Page not found"
The sign-up page loads, but signing up fails with `Page not found - /identity/signup`, and signing in with `Page not found - /identity/login`. The request reached OneUptime under a host name other than `HOST`, so the ingress routed it as a status page's custom domain, where OneUptime's own sign-up and sign-in are not served. Check both of these:

- `HOST` is the address people open, with its port if they use one, such as `oneuptime.example.com:8080`. Run `npm start` after you change it.
- A proxy in front of OneUptime passes on the host name the browser asked for. Caddy does by default, Nginx with `proxy_set_header Host $host;` as in [Use your own reverse proxy](#use-your-own-reverse-proxy), and Apache with `ProxyPreserveHost On`.
:::

:::details The browser warns about the certificate after you set PROVISION_SSL
Until Let's Encrypt issues the certificate, the ingress serves a temporary self-signed one. If the warning stays for more than a few minutes, check that:

- `HOST` is a domain name, not an IP address or `localhost`.
- The domain's DNS record points at this server.
- Port 80 is reachable from the internet, so Let's Encrypt can validate the domain.

When an order fails, the app logs an error that starts with `CoreSSL:EnsurePrimaryHostCertificate`, followed on the same line by Let's Encrypt's own reason and what to do:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details The bundled probe shows Disconnected after you moved the ingress port
The Admin Dashboard lists the probe under **Settings > Shared with All Projects > Global Probes**. It reaches OneUptime at `GLOBAL_PROBE_1_ONEUPTIME_URL`, which is `http://localhost` (port 80) by default. `npm start` moves it to the ingress's port while it points at `localhost`. If you set it to another address, or started OneUptime with the Docker CLI, set it to the ingress's new port, for example `http://localhost:8080`, and restart OneUptime.
:::

:::details OneUptime Health says PostgreSQL queries wait for a lock
**OneUptime Health** counts the queries that have waited more than 30 seconds for a lock, and names the session holding it: its process ID, application, user, address and state, such as `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Five such waits are something to fix, and one that has waited more than 5 minutes is worth a look. A wait for one of OneUptime's own advisory locks never counts: a replica waits for one while another runs the migrations, and writes held to a project's limits take turns on purpose.

The usual cause is a session left in a transaction, such as a `psql` left open after `BEGIN`. End it with the process ID the finding names. Its open transaction is rolled back:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Never end a session that runs a migration: the finding says when the session holding the lock runs one of OneUptime's, and the queries carry on once it is done.
:::

:::details OneUptime Health says a PostgreSQL transaction has been open for hours
OneUptime's own sessions cannot hold a transaction open for long. Another client of its database can: a `psql` left open after `BEGIN`, a long `pg_dump`, a reporting tool, a prepared transaction nobody committed, or a replication slot whose standby or consumer fell behind. Vacuum cannot remove a row such a transaction may still see, so tables and their indexes grow and queries slow down.

**OneUptime Health** names what has held a transaction open for more than an hour: the session, with its process ID, application, user, address and state; the prepared transaction, with its gid; or the replication slot. Past 6 hours, or once it holds vacuum back by more than 100 million transaction IDs, it is something to fix. A backup or a restore, such as `npm run backup`'s `pg_dump`, is said to be one: let it finish unless it is stuck. Never end a session that runs a OneUptime migration.

End a session with the process ID the finding names. Its open transaction is rolled back:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime Health also names a table with more than a million dead rows, over a fifth of its live rows, that vacuum has not cleaned for a day. Once nothing holds vacuum back, vacuum the table the finding names:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that table.
:::

:::details OneUptime Health says PostgreSQL, ClickHouse or Valkey does not answer
**OneUptime Health** says why, with the first line of the error: the connection was refused, the host name does not resolve, TLS failed, authentication failed, the database does not exist, the datastore has all the clients it allows, it is still starting, or it cannot write to its disk. The fix names the settings in `config.env` to change, such as `DATABASE_PASSWORD` for a wrong PostgreSQL password, then `npm start`. A password or a connection string in the error is never shown.

PostgreSQL can answer while OneUptime's queries fail: every connection of OneUptime's own pool is held, by slow or blocked queries, so each query waits for one and fails. OneUptime Health then opens one connection of its own, outside the pool, and says the pool is full while PostgreSQL answers. Its PostgreSQL lock waits and long transactions name the sessions in the way: end those first. A pool that was full as the check began and as it ended, with queries waiting, is worth a look even while its queries still get through.

Each container's pool holds `DATABASE_MAX_OPEN_CONNECTIONS` connections, 50 by default. If OneUptime needs more, raise it in `config.env` within PostgreSQL's `max_connections` (`POSTGRES_MAX_CONNECTIONS`, 500 by default), with room for every container's pool, then run `npm start`.
:::

:::details PostgreSQL's disk is filling up
The bundled PostgreSQL keeps its data in the `postgres` volume, on the server's own disk, which the ClickHouse disk check already watches. When PostgreSQL has a disk of its own, set `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` to its size (`500G`, `500Gi`, or bytes) and run `npm start`: **OneUptime Health** then says how full it is, counting every database and the WAL, worth a look from 80% used and something to fix from 90%, and **Health > Capacity** emails the master admins too. Set it again when you grow the disk.

A replication slot that nothing uses - a standby that was removed, a backup or change-data-capture tool that stopped - keeps every WAL segment since it was last used. OneUptime Health names one that keeps more than 1 GB, with the command that drops it. Drop it only when nothing needs it any more:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

When PostgreSQL refuses a write because its disk is full, OneUptime Health says so for 10 minutes after the last one, whether or not the size is set, and, once PostgreSQL no longer answers, says that its disk stopped it.
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **OneUptime Health > Diagnostic Logs** and raise the log level of one service: the app, the worker (the critical workers with it), the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **Health log** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. For a request that failed, the app also writes a line that says which request it was and what went wrong, so a search of both logs for the reference shows what failed and why:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## Next steps

:::cards
- [Finish setting up the server](/docs/installation/self-hosting-guide#finish-setting-up-the-server): Email, then SMS and calls, each with a test.
- [Quickstart](/docs/introduction/quickstart): Your first monitor, on-call policy and status page.
- [Upgrading OneUptime](/docs/installation/upgrading): What each major version needs from you.
- [Self-Hosted Architecture](/docs/self-hosted/architecture): How the components fit together.
:::
