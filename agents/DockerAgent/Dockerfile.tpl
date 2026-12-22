#
# OneUptime Docker Agent
#
# A pre-configured OpenTelemetry Collector image that monitors Docker
# hosts, containers, and container logs and ships them to OneUptime.
#
# Users only need to supply a few environment variables:
#   - ONEUPTIME_URL               (e.g. https://oneuptime.com)
#   - ONEUPTIME_INGESTION_KEY     (telemetry ingestion key; legacy alias: ONEUPTIME_SERVICE_TOKEN)
#   - DOCKER_HOST_NAME (optional) (friendly host name, defaults to docker-host)
#

FROM otel/opentelemetry-collector-contrib:0.166.0

# Per-build args (GIT_SHA / APP_VERSION / IS_ENTERPRISE_EDITION) are declared at
# the bottom so the COPY layer stays cacheable across the community + enterprise
# build passes.

LABEL org.opencontainers.image.title="OneUptime Docker Agent"
LABEL org.opencontainers.image.description="Pre-configured OpenTelemetry Collector for monitoring Docker hosts and containers with OneUptime."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

# Bake the pre-tuned collector config into the image. The config uses
# env-var substitution (${ONEUPTIME_URL}, ${ONEUPTIME_INGESTION_KEY}, or legacy
# ${ONEUPTIME_SERVICE_TOKEN}) which the collector resolves at startup.
COPY ./agents/DockerAgent/otel-collector-config.yaml /etc/otelcol-contrib/config.yaml

# Default friendly host name — users can override at runtime with
# `-e DOCKER_HOST_NAME=my-host`. The collector resolves this via the
# `${env:DOCKER_HOST_NAME}` placeholder in the baked-in config.
ENV DOCKER_HOST_NAME=docker-host

# Docker Engine API version the docker_stats receiver speaks. EMPTY: the
# receiver negotiates the version with the daemon (one HEAD /_ping, then the
# daemon's own maximum), which works on every Engine the agent supports, 20.10
# (API 1.41) included. The image used to pin 1.44, which a daemon older than
# Engine 25 refuses as "client version 1.44 is too new" -- and the refused
# receiver takes the whole collector down with it, so the agent restart-looped
# on Engine 20.10 to 24. Set it (-e DOCKER_API_VERSION=1.41) only to pin a
# version -- see otel-collector-config.yaml.
ENV DOCKER_API_VERSION=

# The Go runtime's soft memory limit: the memory limiter's limit_mib (512)
# in otel-collector-config.yaml, so the collector collects garbage harder as
# the limiter starts shedding load, however the image is run. The compose
# file and install.sh give the container a quarter more (mem_limit, --memory),
# as the Kubernetes agent's chart sizes its collectors.
ENV GOMEMLIMIT=512MiB

# Run as root so the collector can read the Docker socket and
# /var/lib/docker/containers/*/*-json.log without additional user/group
# configuration. The base image defaults to a non-root user (10001) which
# does not have access to either resource on most hosts.
USER 0:0

# Per-build metadata last so the COPY layer above stays cacheable across the
# community + enterprise build passes.
ARG GIT_SHA
ARG APP_VERSION
ARG IS_ENTERPRISE_EDITION=false
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"

# The base image already sets ENTRYPOINT to the collector binary with
# --config=/etc/otelcol-contrib/config.yaml, so nothing else is needed.
