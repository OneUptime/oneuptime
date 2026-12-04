# Docker Compose

Run a complete, free OneUptime instance on one Linux server with Docker Compose. This page takes you from a fresh server to a running instance, then covers HTTPS, production hardening, backups, updates and removal. To work on OneUptime's own code instead, see [Local Development](/docs/installation/local-development).

:::cards
- [Install OneUptime](#install-oneuptime): From a fresh server to your first account in five steps.
- [Set up HTTPS](#set-up-https): Let OneUptime get a certificate, or put your own proxy in front.
- [Production checklist](#production-checklist): What to settle before real traffic arrives.
- [Update OneUptime](#update-oneuptime): Move to the latest release.
:::

## How it works

Docker Compose runs every part of OneUptime as a container on your server. All traffic enters through the `ingress` container, which routes it to the `app`. The app keeps its data in PostgreSQL, ClickHouse and Valkey. A bundled probe runs your monitors' checks and reports back through the ingress.

```mermaid title="The Docker Compose deployment"
flowchart TB
    Users["Users and agents"]
    Proxy["Your reverse<br/>proxy, optional"]
    Targets["Sites you monitor"]
    subgraph Server["Your server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Datastores"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"without<br/>a proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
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
| `global-runner` | `oneuptime/runner` | The bundled global Runner, which runs runbooks' JavaScript steps and OneUptime AI's code fixes for every project. |
| `postgres` | `postgres:15` | Configuration and state: monitors, incidents, users. Stored in the `postgres` volume. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetry: logs, metrics, traces and exceptions. Stored in the `clickhouse` volume. |
| `valkey` | `valkey/valkey:9.1-alpine` | Cache and queues. It keeps nothing on disk unless you set `VALKEY_APPEND_ONLY=yes`, which keeps queued jobs and accepted telemetry in the `valkey` volume across a restart. |

> [!NOTE]
> The `valkey` service runs [Valkey](https://valkey.io), the BSD-licensed fork of Redis 7.2, configured through the `VALKEY_*` settings in `config.env`. Any Redis-protocol server works — point `VALKEY_HOST` at a managed Redis if you prefer. These settings were named `REDIS_*` until 13.0.0; the old names are still read, the container still answers to the hostname `redis`, and `npm run update` will not rewrite them, so an older `config.env` needs no edits.

For production at scale, or when you need high availability, use the [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) on Kubernetes instead: Docker Compose runs one copy of every service on one server.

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
- **Ports 80 and 443** free on the server. The table below lists every port OneUptime uses on the host.

| Host port | Used by | Setting | What it is for |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | The dashboard, the API, telemetry ingest and Let's Encrypt validation. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS for your instance when OneUptime manages the certificate, and for status pages and dashboards on custom domains. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Lets `npm run backup` and `restore.sh` reach PostgreSQL from the server itself. It is published on `127.0.0.1` only. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | The probe's own server. Nothing outside the server needs it. |

There is also a [video walkthrough](https://youtu.be/j1SWmMW2oL4) of the installation.

## Install OneUptime

On a new Ubuntu, Debian or RHEL-based server, one command can run the steps below for you. It installs Docker, Git and Node.js where they are missing, clones the release branch into a `oneuptime` folder, asks for the address people will use and runs `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

### Standalone quickstart (no clone, no Node.js)

If you already have Docker with the Compose v2 plugin and want to start OneUptime without cloning the repository or installing Node.js on the host, download the standalone `compose.quickstart.yml` file and start it directly:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml
docker compose -f compose.quickstart.yml up -d
```

On first boot, `init-secrets` generates random 256-bit secrets into persisted Docker volumes so restarts reuse them automatically, and ClickHouse configuration is embedded directly inside the Compose file. To set a custom `HOST`, HTTPS, ports, or your own secrets, place a standard `.env` file beside `compose.quickstart.yml` and run `docker compose -f compose.quickstart.yml up -d` again.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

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
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` later makes every value encrypted with the old one unreadable. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

With the Docker CLI, replace the placeholders yourself before the first start:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

The last command prints `0`: no placeholder is left. The loop uses GNU `sed`, which every Linux server has.

## Set up HTTPS

OneUptime serves plain HTTP until you choose one of two ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own reverse proxy |
| --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Your proxy has to serve those domains too |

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

`HOST` has to be a domain name: OneUptime cannot get a certificate for an IP address or for `localhost`. `npm start` automatically generates `LETS_ENCRYPT_ACCOUNT_KEY` when left empty, and `LETS_ENCRYPT_NOTIFICATION_EMAIL` receives Let's Encrypt renewal notices.

#### Restart with the new settings

```bash
npm start
```

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. OneUptime orders the certificate when it starts and then checks it every hour, renewing it when fewer than 30 days are left. Until the first certificate arrives, usually within a few minutes, the ingress serves a temporary self-signed one and your browser warns you.
:::

### Use your own reverse proxy

These steps run the proxy on the same server as OneUptime. If your proxy runs on another machine, skip the first step, point the proxy at port 80 of this server, and let only the proxy reach ports 80 and 443 with your cloud provider's firewall: a visitor who reaches OneUptime around the proxy can choose the address OneUptime counts them by.

:::steps
#### Move the ingress off ports 80 and 443

The proxy needs ports 80 and 443, so move the ingress to other ports, published on this server's loopback address `127.0.0.1` only, so that visitors reach OneUptime through your proxy alone:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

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
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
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

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Check the file and reload Nginx with `sudo nginx -t && sudo systemctl reload nginx`.
:::

Both send `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### Open your instance through the proxy

Open `https://oneuptime.example.com`. You should see the OneUptime sign-in page, served with your proxy's certificate.
:::

> [!NOTE]
> Behind your own proxy, send telemetry over OTLP/HTTP (`/otlp`). OTLP over gRPC reaches OneUptime only when its own ingress ends TLS (`PROVISION_SSL=true`).

## Visitor addresses

OneUptime counts each visitor by the address they connect from: the sign-in limits, the other limits per address, and the IP allowlists of status pages and dashboards all read it. Two setups need a setting for that address to be the visitor's own:

| Setup | Setting |
| --- | --- |
| People reach OneUptime over IPv6, for example through an `AAAA` record | IPv6 on OneUptime's network, in `docker-compose.override.yml` |
| Your own reverse proxy is in front of OneUptime | `TRUSTED_PROXY_HOPS=2`, with the ingress published on `127.0.0.1` (see [Use your own reverse proxy](#use-your-own-reverse-proxy)) |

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

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Production checklist

Docker Compose runs one copy of every service on one server, which suits small teams and homelabs. Before you rely on it, work through this list.

| Area | What to do |
| --- | --- |
| **Secrets** | No value in `config.env` is still a `please-change-this-to-random-value` placeholder. See [Generate random secrets](#generate-random-secrets), and [Change the database password](#change-the-database-password) for an installation that started with the placeholder `DATABASE_PASSWORD`. |
| **HTTPS** | People reach OneUptime over HTTPS and `HTTP_PROTOCOL=https` is set. See [Set up HTTPS](#set-up-https). |
| **Sign-ups** | Once your team has accounts, turn off **Let people sign up** under **Settings > Authentication** in the Admin Dashboard. |
| **Sign-in links** | The sign-in page offers to email people a link that signs them in, which needs a mail server. If you do not want that, turn off **Let people sign in with an emailed link** under **Settings > Authentication** in the Admin Dashboard. See [Sign in with an emailed link](/docs/introduction/your-account#sign-in-with-an-emailed-link). |
| **Firewall** | Only ports 80 and 443 (and SSH) are open to the internet. OneUptime publishes PostgreSQL's port 5400 on `127.0.0.1` only. Close any other port you publish with your cloud provider's firewall: `ufw` rules do not apply to ports Docker publishes. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **Visitor addresses** | The **OneUptime Health** page of the Admin Dashboard does not say that several people sign in from one address. See [Visitor addresses](#visitor-addresses). |
| **Backups** | PostgreSQL is backed up every day and the copies leave the server. See [Back up and restore](#back-up-and-restore). |
| **Email** | A mail server is set up under **Settings > Notifications > Emails** in the Admin Dashboard, so OneUptime can send invitations and notifications. See [SMTP](/docs/emails/smtp). |
| **Disk** | Free space is watched. ClickHouse grows with the telemetry you keep (see [Sizing & Capacity Planning](/docs/installation/sizing)); each container's log is capped at 50 MB (3 rotated files). Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **Updates** | OneUptime is updated at least once a week. Releases ship often. See [Update OneUptime](#update-oneuptime). |
| **High availability** | If you need it, move to the [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) on Kubernetes. |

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

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups).

:::steps
### Give the backup script the database password

Leave `DATABASE_BACKUP_PASSWORD` empty in `config.env` to reuse `DATABASE_PASSWORD` automatically (or set a dedicated backup user password if PostgreSQL runs externally).

### Run the backup

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Run it at least once a day, and back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

Each run tells OneUptime how it went, so Server Setup in the Admin Dashboard shows when the last backup finished, and says so when a backup failed or the last one is more than a week old. A run whose dump failed says so and ends with an error, so a cron job can tell.

### Copy the backups off the server

A backup on the same disk as the database does not survive the loss of that disk.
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
- **Large telemetry volumes (native `BACKUP DATABASE`)**: set `CLICKHOUSE_BACKUP_DESTINATION` in `config.env` to a ClickHouse backup target such as `S3('https://my-bucket.s3.amazonaws.com/oneuptime/ch-{DAY}', 'ACCESS_KEY', 'SECRET_KEY')` or `Disk('backups', 'clickhouse-{DAY}')`, and run `npm run backup -- --clickhouse-native-backup` (or set `CLICKHOUSE_NATIVE_BACKUP=true`). ClickHouse writes directly to object storage or the backup disk without streaming rows through stdout; `{DAY}` and `{TIMESTAMP}` placeholders are expanded automatically.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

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

## Run only what you need

Many servers run OneUptime for one job, such as watching websites and publishing a status page. A master admin can switch off the products nobody uses, for every project on the server at once, under **Settings > Products** in the Admin Dashboard.

- **Presets** set every switch in one click: **Monitoring and status pages** keeps Monitors, Incidents, On-Call, Status Pages and Scheduled Maintenance; **Incident response** adds Alerts, SLOs, Workflows and Runbooks; **Everything** keeps every product. **Choose products one by one** switches a single product. Users, Teams and Project Settings are always on.
- A product that is off is gone from every project's **Products** menu, from Home and from Search, and **Project Settings > Products** shows it as switched off. A link to one of its pages says the product is switched off on this server and who can switch it on.
- The API, workflows and the Slack, Microsoft Teams and Mattermost apps refuse to create, change or delete the product's records, and Ask AI leaves it out. Reading still works, because products that stay on show records of others: an incident names its monitors.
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

Six services still run: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` and `valkey`. ClickHouse stays, because monitors keep their results and logs in it. On Kubernetes, set `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` and `globalRunner.enabled: false` in the Helm values.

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

On a server where Docker has less than 16 GB of memory, `npm start` gives each service a memory limit of its own and writes it into `config.env`. A busy moment then makes one service work within its own limit, instead of running the whole server out of memory. With PostgreSQL's shared buffers, the limits come to about four fifths of the memory, and `npm start` prints what it set.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of `global-runner`, in MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` is 2048 MB on every server it is set on: room for the probe and one synthetic check of up to 1.5 GiB, so `probe-1` runs its synthetic checks one at a time, and its log says so when it starts. It is not part of the four fifths, as a check's browser, usually 600 to 900 MiB, takes its memory only while the check runs. While `config.env` sets `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` or `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` gives `probe-1` no limit, and says so at every start: a `config.env` from release 18.3.0 or earlier sets them to `4` and `1610612736`, four checks at once of up to 1.5 GiB each, which 2048 MB cannot hold. Empty both to have the limit set.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

A Node.js service that needs more than its limit stops with `JavaScript heap out of memory` in its logs and restarts. If it keeps restarting, `npm run doctor` names the setting to raise. ClickHouse refuses a query that would take more than its limit, and a full Valkey refuses writes, which the senders of telemetry retry. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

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

Layer `docker-compose.scale.yml` to raise PostgreSQL, ClickHouse, and Valkey memory limits and optionally isolate dedicated `worker`, `telemetry-writer`, and `pgbouncer` tiers using Docker Compose profiles:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| Profile | What it adds | Matching `config.env` settings |
| --- | --- | --- |
| `worker` | Dedicated BullMQ queue workers (`WORKER_REPLICAS`, default `2`). | Set `DISABLE_QUEUE_WORKERS=true` so `app` only serves API/UI/ingest. |
| `telemetry-writer` | Fixed-size ClickHouse fan-in writer tier (`TELEMETRY_WRITER_REPLICAS`, default `2`). | Set `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer transaction connection pooler on internal port `6432`. | Set `DATABASE_HOST=pgbouncer` and `DATABASE_PORT=6432`. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

The `worker` containers start only the queue workers (`APP_ROLE=worker`), and the `telemetry-writer` containers only the telemetry endpoints (`APP_ROLE=telemetry-writer`): neither serves the API, the UI or the docs, nor listens for OTLP over gRPC or MQTT. To have one start the API, UI and docs as well, set `WORKER_APP_ROLE=all` or `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and `SCALE_VALKEY_MAX_MEMORY`.

## Update OneUptime

Back up first, then run:

```bash
git checkout release
npm run update
```

`npm run update` adds any new settings from `config.example.env` to your `config.env` (your own values stay), pulls the new images and restarts OneUptime. Like `npm start`, it ends with **OneUptime is up!**

Moving to a new major version (13 to 14, for example) can need more: read [Upgrading OneUptime](/docs/installation/upgrading) before you start.

`APP_TAG=release` in `config.env` always pulls the latest release of the Community Edition. To stay on one version, set `APP_TAG` to its number, such as `14.0.22`. For the Enterprise Edition, the tags are `enterprise-release` and `enterprise-14.0.22`.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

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

## Check your installation

When something does not work, run the doctor in the `oneuptime` folder:

```bash
npm run doctor
```

It lists what is wrong, worst first, each line with the exact fix, and ends with **Everything looks right.** or the number of things to fix. It checks every container and shows the last lines of the log of any that is not running, `config.env`, that `HOST` reaches this server and that a proxy in front of it passes on the host name and `X-Forwarded-Proto`, the certificate when `PROVISION_SSL` is on, and free disk. It also asks OneUptime what it sees of itself: PostgreSQL, ClickHouse and Valkey, the migrations, the queues, the version, and the server's setup steps, such as email and probes. Lines marked • are worth knowing but no fault, and are not counted: which products are switched off on this server, and where that was set. A name in `SERVER_PRODUCTS` that OneUptime does not know is marked ! as worth a look. `npm start` ends with the same checks, and says only what needs attention. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

To see the recent errors of every service as well, each with the service named:

```bash
npm run doctor -- --logs
```

It exits with `1` when something marked ✗ needs fixing, so a script can run it. The Admin Dashboard shows what OneUptime sees of itself at the top of **OneUptime Health**, and on Kubernetes `HelmChart/Public/diagnose.sh` prints it, then checks the address people open and its certificate.

## Troubleshooting

Start with `npm run doctor`: it names most of the problems below, with their fixes.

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
The check that ends `npm start` gave up before OneUptime answered. The first start can take longer than the check waits, while images download and the databases are created. See what is running and read the logs:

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

When an order fails, the app logs an error that starts with `CoreSSL:EnsurePrimaryHostCertificate`, followed by the reason:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details The bundled probe shows Disconnected after you moved the ingress port
The Admin Dashboard lists the probe under **Settings > Shared with All Projects > Global Probes**. It reaches OneUptime at `GLOBAL_PROBE_1_ONEUPTIME_URL`, which is `http://localhost` (port 80) by default. `npm start` moves it to the ingress's port while it points at `localhost`. If you set it to another address, or started OneUptime with the Docker CLI, set it to the ingress's new port, for example `http://localhost:8080`, and restart OneUptime.
:::

## Next steps

:::cards
- [Finish setting up the server](/docs/installation/self-hosting-guide#finish-setting-up-the-server): Email, then SMS and calls, each with a test.
- [Quickstart](/docs/introduction/quickstart): Your first monitor, on-call policy and status page.
- [Upgrading OneUptime](/docs/installation/upgrading): What each major version needs from you.
- [Self-Hosted Architecture](/docs/self-hosted/architecture): How the components fit together.
:::
