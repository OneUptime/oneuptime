# OneUptime Docker Agent

Monitor Docker hosts, containers, and container logs with OneUptime using a pre-configured OpenTelemetry Collector.

The agent is published as a Docker image — `oneuptime/docker-agent` — that bundles a tuned collector config. Just pass a few environment variables and run it.

## Prerequisites

- Docker Engine 20.10+
- Access to `/var/run/docker.sock`
- Containers you want to collect logs from must use the **`json-file`** log driver (this is Docker's default). The agent tails `/var/lib/docker/containers/*/*-json.log` via the OpenTelemetry filelog receiver, which cannot parse Docker's `local` driver (binary protobuf) or any other driver. See [Log Driver Requirement](#log-driver-requirement) below.

## Quick Start — `docker run`

```bash
docker run -d \
  --name oneuptime-docker-agent \
  --user 0:0 \
  --restart unless-stopped \
  --memory 640m \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -v /var/lib/docker/containers:/var/lib/docker/containers:ro \
  -e ONEUPTIME_URL="https://oneuptime.com" \
  -e ONEUPTIME_INGESTION_KEY="your-ingestion-key" \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/docker-agent:release
```

That's it. The host will appear automatically in the Docker section of OneUptime.

## Quick Start — Install Script

```bash
curl -fsSL https://oneuptime.com/install/docker-agent -o install.sh
bash install.sh
```

The script asks for your OneUptime URL, the service token and a name for the host, then starts the agent and the [AI agent](#ai-agent) (`--no-ai-agent` leaves it out). Every OneUptime serves this script and the agent's `docker-compose.yml` for its own release, at `<your OneUptime URL>/install/docker-agent`: on a self-hosted OneUptime, use its URL in place of `https://oneuptime.com`. The first line saves the script as `install.sh`, so you can read it before you run it.

## Quick Start — Docker Compose

Download `docker-compose.yml` from your OneUptime into a new folder:

```bash
mkdir oneuptime-docker-agent && cd oneuptime-docker-agent
curl -fsSLO https://oneuptime.com/install/docker-agent/docker-compose.yml
```

Create a `.env` file next to it:

```bash
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-ingestion-key
DOCKER_HOST_NAME=my-docker-host
```

Then start the agent:

```bash
docker compose up -d
```

## Environment Variables

| Variable                           | Required | Description                                                                                                                                                              |
| ---------------------------------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `ONEUPTIME_URL`                    | Yes      | Your OneUptime instance URL                                                                                                                                              |
| `ONEUPTIME_INGESTION_KEY`          | Yes      | Telemetry ingestion key (_Project Settings → Telemetry & APM → Ingestion Keys_). Legacy alias `ONEUPTIME_SERVICE_TOKEN` is also accepted.                                |
| `DOCKER_HOST_NAME`                 | No       | Friendly name for this host (default: `docker-host`)                                                                                                                     |
| `DOCKER_API_VERSION`               | No       | Docker Engine API version the agent speaks. Empty by default: the agent negotiates it with the daemon, so Docker Engine 20.10 and later all work. Set it only to pin one |
| `ONEUPTIME_LOG_OPERATOR_1` to `_5` | No       | Collector (stanza) operators of your own, one each as JSON, for a log format the agent does not read; see Log formats of your own below. Unset: none.                    |

## Image Tags

| Tag                                         | Description                        |
| ------------------------------------------- | ---------------------------------- |
| `oneuptime/docker-agent:release`            | Latest stable release (community)  |
| `oneuptime/docker-agent:enterprise-release` | Latest stable release (enterprise) |
| `oneuptime/docker-agent:<version>`          | Pinned version, e.g. `10.0.31`     |
| `ghcr.io/oneuptime/docker-agent:release`    | Same image mirrored on GHCR        |

## Collected Metrics

- **CPU**: `container.cpu.usage.total`, `container.cpu.utilization`, `container.cpu.throttling_data.throttled_time`
- **Memory**: `container.memory.usage.total`, `container.memory.usage.limit`, `container.memory.percent`
- **Network**: `container.network.io.usage.rx_bytes`, `container.network.io.usage.tx_bytes`
- **Block I/O**: `container.blockio.io_service_bytes_recursive`, split by its `operation` attribute (`read`, `write`)
- **Container Info**: `container.uptime`, `container.restarts`, `container.restarts.increase`, `container.pids.count`

`container.restarts` is Docker's RestartCount for the container: the times its restart policy restarted it, a lifetime total that a restart by hand or a recreated container starts again at 0. `container.restarts.increase` is what OneUptime's Container Restart Loop alert counts: sent with every sample, it is the restarts since the agent's previous sample of that container, however far back that was, so their sum over a window is every restart in it (see `transform/restarts-increase-source` and `cumulative_to_delta/restarts-increase` in `otel-collector-config.yaml`). A container's first sample after the agent starts, and a sample whose count went down, send none. Docker reports a container it is restarting as running, so the agent keeps sampling a crash-looping container between its runs. An agent from before `container.restarts.increase` existed does not send it, and the alert never fires: update the agent.

`container.cpu.utilization` is the CPU a container used over each 30-second collection interval, as a percent of one core: 100% is one full core, so a container busy on two cores reads 200%, as `docker stats` counts it. The agent works it out from `container.cpu.usage.total` (see `otel-collector-config.yaml`), so the two always agree. A container has no CPU percent at its first reading after the agent or the container starts. The `docker_stats` receiver's own CPU percent is turned off: since collector 0.150.0 it comes from a single stats reading and is a flat line that does not follow the load.

`container.memory.percent` is the memory in use as a percent of the container's memory limit, or of the host's memory when it has none, sent with the unit `%`.

## Collected Logs

Container logs are automatically collected from `/var/lib/docker/containers/*/*-json.log` and enriched with container metadata (container id, image, runtime, host name) plus a derived severity. The severity is the level the line names: a level word (`app.INFO:`, `{"level":"warn"}`, `[ERROR]`, `level=error`, `2026-11-23T18:58:14.670Z [INFO]`, PostgreSQL's `LOG:`), klog's `I`/`W`/`E`/`F` prefix, or pino's numeric `"level":30`; an exception's traceback or panic counts as `ERROR`, and a Python or Node warning category as `WARN`. A level word is only believed where a level actually sits — in the line's leading preamble, or as the value of a level field (`level`, `lvl`, `severity`, `levelname`, `log.level`, `@level`) anywhere in the line — so an ordinary message that merely mentions "error" or "panic" in passing is not classified by it. A line that names no level is `INFO` on stdout, and has no severity on stderr (it shows as Unspecified): programs write every level of their diagnostics to stderr, so the stream says nothing about a line's level. Logs are shipped in the native OpenTelemetry log record format, so `severityText`, `severityNumber`, `body`, `attributes`, `traceId`, and `spanId` are all populated.

### Log formats of your own

For a log format the agent does not read, give it up to five collector (stanza) operators of your own, each as JSON in `ONEUPTIME_LOG_OPERATOR_1` to `ONEUPTIME_LOG_OPERATOR_5`. They run on every container log line after the agent has read its container and stream, and before it reads the line's level. To set a level, write it to `attributes.severity_text` as a word the agent reads (`ERROR`, `warn`, `critical`, ...), and hand the line on to `severity-router`: the agent reads that first, through the one severity parser, so the word means what it means everywhere else in OneUptime. An operator that sets the severity itself (a `severity_parser`) is overwritten, as the agent reads every line's level after yours. An unset variable is a `noop`.

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
```

The collector does not start on an operator it cannot build, so each way of running the agent checks them with the collector's own `validate` first:

- `install.sh`, run with them set, validates the agent's config with them in the agent's image before it touches the agent you have, and stops with the collector's message if it refuses them.
- Docker Compose: put them in `.env`, single-quoted. The Compose file's `oneuptime-docker-agent-config-check` service runs the same check first, and the agent starts only if it passes.
- `docker run`: run the check yourself with the agent's variables, `docker run --rm -e ONEUPTIME_LOG_OPERATOR_1 ... oneuptime/docker-agent:release validate --config=/etc/otelcol-contrib/config.yaml`, before you start the agent with them.

`Tests/Ops/agent-log-severity-behaviour.sh` runs the documented example through this agent's real collector, and the docs' "Reading a log format of your own" explains it.

### Log Driver Requirement

The agent only ingests logs from containers that use Docker's **`json-file`** log driver. This is Docker's default, but some installations override it to `local` (which writes binary protobuf chunks to `local-logs/` instead of `*-json.log` files) or to a remote driver (`journald`, `syslog`, `fluentd`, `gelf`, etc.) — none of which the filelog receiver can read.

**To check a container's current log driver:**

```bash
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
```

**To check the daemon default:**

```bash
docker info --format '{{.LoggingDriver}}'
```

**To switch a Compose service to `json-file` with sensible rotation**, add a `logging` block to each service:

```yaml
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "json-file"
      options:
        max-size: "100m"
        max-file: "5"
```

**To switch the daemon default** (affects all containers created afterwards), edit `/etc/docker/daemon.json`:

```json
{
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "100m",
    "max-file": "5"
  }
}
```

Then restart Docker and recreate (not just restart) the affected containers — the log driver is baked in at container create time, so an existing container will keep its old driver until it is removed and recreated.

## AI agent

`install.sh` and `docker-compose.yml` also run the **OneUptime AI agent** for this host: a second container, `oneuptime-docker-ai-agent` (image `oneuptime/resource-ai-agent`), that runs the `docker` commands OneUptime AI asks for while it investigates an incident or alert here. It shares the collector's settings (`ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY`, `DOCKER_HOST_NAME`), so it serves exactly the host the collector reports, and it appears on the host's **AI → AI agent** page in OneUptime.

- **Read-only by default.** It runs commands such as `docker ps`, `docker logs --tail 200 NAME`, `docker inspect` and `docker stats --no-stream`, never `exec`, `run`, `rm`, `prune` or docker's global flags (`-H`, `--context`). Environment values in `docker inspect` output are masked before anything leaves the host.
- **Fixes are opt-in.** Set `ONEUPTIME_AI_ALLOW_WRITES=true` (in `.env`, or re-run `install.sh` with it) to let it restart, start, stop, pause, kill or change the limits of a named container. `ONEUPTIME_AI_FIXES` beside it says whether each fix needs approval (`ask-for-approval`, `automatic` or `bypass-approval`), and the host's AI agent page in OneUptime shows it, read-only. `ONEUPTIME_AI_WRITE_TARGETS` (comma-separated globs such as `web-*,api-*`) limits which containers; `ONEUPTIME_AI_PROTECTED_TARGETS` adds containers it must never change. It never changes itself or the collector.
- It runs as root because the Docker socket is root-owned. The socket's `:ro` mount does not make the Docker API read-only; the agent's command policy is the limit.
- To leave it out: `install.sh --no-ai-agent` (or `ONEUPTIME_INSTALL_AI_AGENT=false`), or delete the `oneuptime-docker-ai-agent` service from `docker-compose.yml`. To remove it later: `docker rm -f oneuptime-docker-ai-agent`.

Without the installer:

```bash
docker run -d \
  --name oneuptime-docker-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -e ONEUPTIME_URL="https://oneuptime.com" \
  -e ONEUPTIME_INGESTION_KEY="your-ingestion-key" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/resource-ai-agent:release
```

Logs: `docker logs -f oneuptime-docker-ai-agent`. Every setting is described in the [resource AI agent README](../ResourceAIAgent/README.md).

## Upgrading

```bash
docker pull oneuptime/docker-agent:release
docker rm -f oneuptime-docker-agent
# Re-run the `docker run` command above
```

Or with Compose:

```bash
docker compose pull
docker compose up -d
```

## Uninstalling

```bash
docker rm -f oneuptime-docker-agent
```

## Building the Image Locally

If you want to build the image yourself (for development or air-gapped environments), from the repo root:

```bash
npm run prerun  # generates Dockerfile from Dockerfile.tpl
docker build -f ./agents/DockerAgent/Dockerfile -t oneuptime/docker-agent:local .
```

## Troubleshooting

### Docker Socket Permission Denied

The agent must run as root (`--user 0:0`) to access `/var/run/docker.sock`. Ensure the `--user 0:0` flag (or `user: "0:0"` in Compose) is present.

### Container Exits With "client version is too new"

```
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

The daemon refuses a client newer than its own maximum, the receiver fails to start,
and the collector exits with it — so the container restart-loops. The image's
`DOCKER_API_VERSION` is **empty**, and empty asks the Docker SDK to negotiate the
version with the daemon (one `HEAD /_ping`, then the daemon's own maximum), which works
on Docker Engine 20.10 and later. So this means a version is pinned: by
`-e DOCKER_API_VERSION=...` (or the Compose `environment:` list), or by an older image,
which pinned `1.44` (Docker Engine 20.10 to 24 refuse it). Pull the latest image and
start the agent again without the variable:

```bash
docker pull oneuptime/docker-agent:release
docker rm -f oneuptime-docker-agent
# Re-run the `docker run` command above, without -e DOCKER_API_VERSION
```

To pin a version anyway, use no more than the daemon's maximum:

```bash
docker version --format '{{ .Server.APIVersion }}'   # e.g. 1.41 on Engine 20.10
docker run -d ... -e DOCKER_API_VERSION=1.41 ...     # or set it in Compose
```

`install.sh` passes `DOCKER_API_VERSION` on to the agent when you run it with one set
(`DOCKER_API_VERSION=1.41 bash install.sh`). Newer daemons still serve older API
versions, so a pinned value keeps working after the daemon is upgraded.

### No Container Logs in the Dashboard

If metrics show up but the **Logs** tab is empty (or only shows logs from the agent itself), the most common cause is that your containers are not using the `json-file` log driver.

**Diagnose:**

```bash
# 1. Check the agent's filelog receiver — this should list each container log it is watching
docker logs oneuptime-docker-agent 2>&1 | grep -E "Started watching file|no files match"

# 2. Check which log driver your containers are actually using
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'

# 3. Check whether the log file the receiver expects actually exists
docker run --rm --volumes-from oneuptime-docker-agent alpine:3.19 \
  sh -c 'ls /var/lib/docker/containers/*/*-json.log 2>&1 | head'
```

If step 1 shows `no files match the configured criteria`, or step 3 returns no files for the containers you care about, those containers are not using `json-file`. See [Log Driver Requirement](#log-driver-requirement) for how to switch.

After changing the log driver, you must **recreate** (not just restart) each container, because Docker binds the log driver to the container at create time:

```bash
# For docker compose
docker compose up -d --force-recreate <service>

# For plain docker
docker rm -f <container>
docker run ... <image>
```

### Logs Are Ingested but Don't Appear on a Specific Docker Host Page

The Docker host page filters by `resource.host.name` equal to the host's `hostIdentifier`. This value is taken from the `DOCKER_HOST_NAME` environment variable passed to the agent. If you change `DOCKER_HOST_NAME` after the host is auto-registered, OneUptime will create a second host row with the new name and logs will appear under that one.

```bash
# Confirm the agent is stamping the expected host name
docker inspect oneuptime-docker-agent --format '{{range .Config.Env}}{{println .}}{{end}}' | grep DOCKER_HOST_NAME
```

### Common Commands

```bash
# Check agent status
docker ps --filter name=oneuptime-docker-agent

# View agent logs
docker logs -f oneuptime-docker-agent

# Verify Docker socket access — the agent image has no shell, so look from a
# throwaway container that shares its mounts
docker run --rm --volumes-from oneuptime-docker-agent alpine:3.19 ls -la /var/run/docker.sock
```

## Remote Configuration (OpAMP) Roadmap

Today, **Hosts** in OneUptime already receive centralized collector configuration over [OpAMP](https://oneuptime.com/docs/telemetry/hosts). The Docker Agent currently uses its bundled `otel-collector-config.yaml` and environment variables (`ONEUPTIME_INGESTION_KEY`, with `ONEUPTIME_SERVICE_TOKEN` accepted as a legacy alias). Planned OpAMP support will enable centralized remote configuration updates from OneUptime while maintaining full backwards compatibility with `docker run` and Docker Compose deployments.
