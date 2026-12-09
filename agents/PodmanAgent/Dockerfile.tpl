#
# OneUptime Podman Agent
#
# A pre-configured OpenTelemetry Collector image that monitors Podman
# hosts, containers, and container logs and ships them to OneUptime.
#
# Users only need to supply a few environment variables:
#   - ONEUPTIME_URL               (e.g. https://oneuptime.com)
#   - ONEUPTIME_INGESTION_KEY     (telemetry ingestion key; legacy alias: ONEUPTIME_SERVICE_TOKEN)
#   - PODMAN_HOST_NAME (optional) (friendly host name, defaults to podman-host)
#

FROM otel/opentelemetry-collector-contrib:0.166.0

# Per-build args (GIT_SHA / APP_VERSION / IS_ENTERPRISE_EDITION) are declared at
# the bottom so the COPY layer stays cacheable across the community + enterprise
# build passes.

LABEL org.opencontainers.image.title="OneUptime Podman Agent"
LABEL org.opencontainers.image.description="Pre-configured OpenTelemetry Collector for monitoring Podman hosts and containers with OneUptime."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

# Bake the pre-tuned collector config into the image. The config uses
# env-var substitution (${ONEUPTIME_URL}, ${ONEUPTIME_INGESTION_KEY}, or legacy
# ${ONEUPTIME_SERVICE_TOKEN}) which the collector resolves at startup.
COPY ./agents/PodmanAgent/otel-collector-config.yaml /etc/otelcol-contrib/config.yaml

# Default friendly host name — users can override at runtime with
# `-e PODMAN_HOST_NAME=my-host`. The collector resolves this via the
# `${env:PODMAN_HOST_NAME}` placeholder in the baked-in config.
ENV PODMAN_HOST_NAME=podman-host

# Docker API version the docker_stats receiver speaks to Podman's socket.
# EMPTY: the receiver negotiates the version with the socket (one HEAD /_ping,
# then the version the socket reports). The image used to pin 1.44, which a
# server that enforces its maximum refuses as
# "client version 1.44 is too new", taking the whole collector down with it.
# Set it (-e DOCKER_API_VERSION=1.41) only to pin a version -- see
# otel-collector-config.yaml.
ENV DOCKER_API_VERSION=

# The Go runtime's soft memory limit: the memory limiter's limit_mib (512)
# in otel-collector-config.yaml, so the collector collects garbage harder as
# the limiter starts shedding load, however the image is run. The compose
# file and install.sh give the container a quarter more (mem_limit, --memory),
# as the Kubernetes agent's chart sizes its collectors.
ENV GOMEMLIMIT=512MiB

# Run as root so the collector can read the Podman socket and
# /var/lib/containers/storage/.../ctr.log without additional user/group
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
