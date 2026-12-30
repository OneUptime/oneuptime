# OneUptime Probe

[OneUptime](https://oneuptime.com) is an open-source observability platform:
uptime and API monitoring, status pages, incident management, on-call
scheduling, logs, metrics and traces in one place.

This image is OneUptime's monitoring probe. It runs HTTP, TCP, ping, SSL, DNS,
SQL Server and other monitors from wherever it is deployed, and reports to your
OneUptime. It is the image every OneUptime release publishes on Docker Hub as
`oneuptime/probe`, on Iron Bank's Debian 12 image. It is licensed under the
Apache License 2.0 ([LICENSE](LICENSE)).

Synthetic (browser) monitors run in a separate image, `oneuptime/browser-runner`,
beside the probe. That image has no Iron Bank project yet, so a probe from this
image runs every other kind of monitor.

## How it is built

The Dockerfile copies these out of the release's image, which
`hardening_manifest.yaml` pins by digest:
- the probe, `/usr/local/bin/oneuptime`, one Rust binary;
- its health check, `/usr/local/bin/oneuptime-healthcheck`;
- `/usr/local/bin/oneuptime-network-rights`, which starts the probe with the
  rights to ping and to open ports below 1024;
- `fping`, for network scans, which the release builds from its source: Debian's
  hears no reply in a container without raw sockets;
- Data Security's names-and-addresses model, `/usr/src/DataSecurityModel`;
- the CA certificates the release trusts, `/usr/local/share/ca-certificates`.

These go onto Iron Bank's Debian 12 image. The release compiles the probe and
`fping` on Debian 12, so they run unchanged. The Dockerfile then installs the
Debian packages with what the release starts and loads:
- `iputils-ping` and `traceroute`, for the network checks;
- `tcpdump`, for the packet captures started from the dashboard;
- `libgssapi-krb5-2`, which SQL Server monitors use to sign in with Windows
  Integrated Authentication (Kerberos);
- `ca-certificates`, `libcap2-bin`.

It sets the release's environment, entrypoint (`oneuptime-network-rights`, which
starts `/usr/local/bin/oneuptime`), start command (`--role probe`) and health
check. The source is
[IronBank/Probe](https://github.com/OneUptime/oneuptime/tree/main/IronBank/Probe)
in OneUptime's repository.

The container runs as user and group 65532 (`nonroot`), as the release's does.
`oneuptime-network-rights` has the file capabilities `cap_net_raw` and
`cap_net_bind_service` and hands them on to the probe, so ping monitors work
without root and the probe receives SNMP traps on UDP port 162. No program in
the image has the setuid or setgid bit.

## Running it

It is deployed with the rest of OneUptime by OneUptime's Helm chart, which can
run this image in place of the Docker Hub one:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime \
  --set host=oneuptime.example.com \
  --set image.overrides.probe=registry1.dso.mil/ironbank/oneuptime/probe:<tag> \
  --set "imagePullSecrets[0].name=<your Registry1 pull secret>"
```

Documentation: [oneuptime.com/docs/probe/custom-probe](https://oneuptime.com/docs/probe/custom-probe).

## Support

Questions and issues: [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues),
or hello@oneuptime.com.
