# OneUptime App

[OneUptime](https://oneuptime.com) is an open-source observability platform:
uptime and API monitoring, status pages, incident management, on-call
scheduling, logs, metrics and traces in one place.

This image is the OneUptime App, the server behind OneUptime's dashboard, API,
background workers and telemetry ingestion. It is the Enterprise Edition, which
every OneUptime release publishes on Docker Hub as `oneuptime/app:enterprise-<version>`,
on Iron Bank's Debian 12 image. Beyond core monitoring, it adds SCIM
provisioning, audit logs, team compliance rules, database backups and instance
health dashboards.

## License

The core of OneUptime is under the Apache License 2.0. Its `ee/` directory, the
enterprise features, is under the OneUptime Enterprise License. Both are in
[LICENSE](LICENSE).

Production use needs an Enterprise license: contact sales@oneuptime.com.
Without one, the image runs a 14-day trial, for evaluation, development and
testing. After the trial, SCIM and audit logging stop and enterprise
configuration becomes read-only, while core monitoring carries on. A license
activated later, in the Admin Dashboard under Settings > License, turns them
back on without a restart.

## How it is built

The Dockerfile copies these out of the release's image, which
`hardening_manifest.yaml` pins by digest:
- the App, `/usr/local/bin/oneuptime`, one Rust binary: the Enterprise
  Edition's server;
- its health check, `/usr/local/bin/oneuptime-healthcheck`;
- `pg_dump` and `pg_restore` for PostgreSQL 16, 17 and 18, which database
  backups run, in `/usr/lib/postgresql`, with the release's `libpq.so.5`
  (Debian 12's is PostgreSQL 15's);
- `/usr/src`: the web frontends' built files and pages, the docs and the API
  reference, and what the App serves at `/install` (the agents and the install
  scripts).

These go onto Iron Bank's Debian 12 image. The release compiles the App on
Debian 12 and takes the PostgreSQL tools from it, so they run unchanged. The
Dockerfile then installs `ca-certificates`, and the libraries the PostgreSQL
tools link: `libgssapi-krb5-2`, `libldap-2.5-0`, `liblz4-1` and `libzstd1`.

It sets the release's environment, entrypoint (`/usr/local/bin/oneuptime`) and
health check. The source is
[IronBank/App](https://github.com/OneUptime/oneuptime/tree/main/IronBank/App)
in OneUptime's repository.

The container runs as user and group 1000 (`nonroot`), as the release's does.

## Running it

The App needs PostgreSQL, Redis (or Valkey) and ClickHouse. It is usually
deployed with the rest of OneUptime by OneUptime's Helm chart, which can run
this image in place of the Docker Hub one:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime \
  --set host=oneuptime.example.com \
  --set image.overrides.app=registry1.dso.mil/ironbank/oneuptime/app:<tag> \
  --set "imagePullSecrets[0].name=<your Registry1 pull secret>"
```

| | |
| --- | --- |
| Port | 3002 (HTTP) |
| User | `nonroot` (1000) |
| Health | `GET /status/live` and `GET /status/ready` |
| Configuration | Environment variables: see OneUptime's [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) |

Documentation: [oneuptime.com/docs](https://oneuptime.com/docs).

## Support

Questions and issues: [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues),
or hello@oneuptime.com.
