# OneUptime Runner

[OneUptime](https://oneuptime.com) is an open-source observability platform:
uptime and API monitoring, status pages, incident management, on-call
scheduling, logs, metrics and traces in one place.

This image is OneUptime's runner: a self-hosted agent that executes runbook
steps in your own infrastructure, runs `kubectl` for OneUptime AI on the
clusters it is given access to, and, when enabled, opens AI code-fix pull
requests in your repositories. It is the image every OneUptime release
publishes on Docker Hub as `oneuptime/runner`, on Iron Bank's Debian 12
image. It is licensed under the Apache License 2.0 ([LICENSE](LICENSE)).

## How it is built

The Dockerfile copies four things out of the release's image, which
`hardening_manifest.yaml` pins by digest:
- the runner, `/usr/local/bin/oneuptime-runner`, one Rust binary;
- `kubectl`, which the release downloads from Kubernetes and checks against its
  sha256;
- Node.js and npm, which runbook steps run with;
- the CA certificates the release trusts, `/usr/local/share/ca-certificates`.

These go onto Iron Bank's Debian 12 image, the Debian the release is built on.
The Dockerfile then installs the Debian packages the release keeps:
- `bash`, `bzip2`, `curl`, `git`, `openssh-client`, `procps`, `unzip`, `wget`
  and `xz-utils`, which runbook steps run with;
- `tini`, the entrypoint, which reaps the processes steps leave behind;
- `libatomic1` and `libstdc++6`, the libraries Node.js links;
- `ca-certificates`.

It sets the release's environment, working directory (`/app`) and entrypoint
(`tini`, which starts `/usr/local/bin/oneuptime-runner`). The source is
[IronBank/Runner](https://github.com/OneUptime/oneuptime/tree/main/IronBank/Runner)
in OneUptime's repository.

The container runs as user and group 1000 (`node`), as the release's does, with
the home folder `/home/node`.

## Running it

It connects to your OneUptime. It is deployed with the rest of OneUptime by
OneUptime's Helm chart, which can run this image in place of the Docker Hub
one:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime \
  --set host=oneuptime.example.com \
  --set image.overrides.runner=registry1.dso.mil/ironbank/oneuptime/runner:<tag> \
  --set "imagePullSecrets[0].name=<your Registry1 pull secret>"
```

| | |
| --- | --- |
| Port | 3875 (HTTP) |
| User | `node` (1000) |
| Health | `GET /status/live` and `GET /status/ready` |
| Metrics | `GET /metrics`, in Prometheus's format |
| Configuration | Environment variables: see [Runners](https://oneuptime.com/docs/runbooks/agents#environment-variables) in OneUptime's documentation |

Documentation: [oneuptime.com/docs/runbooks/agents](https://oneuptime.com/docs/runbooks/agents).

## Support

Questions and issues: [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues),
or hello@oneuptime.com.
