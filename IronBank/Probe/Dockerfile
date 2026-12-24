# OneUptime Probe (Rust) for Iron Bank
#
# Iron Bank (registry1.dso.mil) builds this file in its own pipeline, from the
# hardening_manifest.yaml beside it, without internet access: the image it
# ships must start from one of Iron Bank's own images, and anything else the
# build reads is a resource the manifest pins by digest or checksum. So the
# probe is not built here. hardening_manifest.yaml pins the probe image of a
# OneUptime release (rust/Dockerfile.probe), and this copies out of it the
# compiled `oneuptime`, `oneuptime-healthcheck` and `oneuptime-open-port`
# binaries and custom CA certificates onto Iron Bank's Debian 12 slim image,
# with zero Node.js, Playwright, or Chromium.
#
# A COPY --from brings files and nothing else, so everything else the
# release's Dockerfile sets is set again here: its Debian network packages,
# the file capabilities of ping (cap_net_raw) and oneuptime-open-port
# (cap_net_bind_service, for SNMP traps on UDP 162), nonroot user 65532:65532,
# the labels the manifest cannot carry, the environment, the healthcheck, the
# entrypoint, and the default CMD. Tests/Ops/IronBankProjects.test.js holds
# them to rust/Dockerfile.probe, and Scripts/IronBank/PinRelease.js moves the
# release, its version and its commit together. IronBank/README.md describes
# the whole process.

ARG BASE_REGISTRY=registry1.dso.mil
ARG BASE_IMAGE=ironbank/opensource/debian/debian
ARG BASE_TAG=12-slim

# The release, a resource of hardening_manifest.yaml: Iron Bank's pipeline
# pulls it by digest and gives it this name before it builds.
FROM oneuptime/probe:18.3.0 AS release

FROM ${BASE_REGISTRY}/${BASE_IMAGE}:${BASE_TAG}

USER root

COPY --from=release /usr/local/share/ca-certificates /usr/local/share/ca-certificates
COPY --from=release /usr/local/bin/oneuptime /usr/local/bin/oneuptime
COPY --from=release /usr/local/bin/oneuptime-healthcheck /usr/local/bin/oneuptime-healthcheck
COPY --from=release /usr/local/bin/oneuptime-open-port /usr/local/bin/oneuptime-open-port
COPY --from=release /usr/src/DataSecurityModel /usr/src/DataSecurityModel

# iputils-ping carries cap_net_raw+p (permitted, not effective) so ping works
# both with unprivileged ICMP sockets and raw sockets without failing under
# Kubernetes Pod Security `restricted` where effective file capabilities are rejected.
# tcpdump runs the packet captures started from the dashboard, with no
# privilege of its own.
RUN apt-get update \
    && apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates dnsutils fping iputils-ping krb5-user libcap2-bin libgssapi-krb5-2 tcpdump traceroute \
    && update-ca-certificates \
    && setcap cap_net_raw+p /usr/bin/ping \
    && setcap cap_net_bind_service=ep /usr/local/bin/oneuptime-open-port \
    && groupadd --gid 65532 --system nonroot \
    && useradd --uid 65532 --gid 65532 --system --no-create-home --shell /usr/sbin/nologin nonroot \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

# The release's labels that Iron Bank's schema does not let
# hardening_manifest.yaml carry.
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs/probe/custom-probe"
LABEL org.opencontainers.image.revision="cad2239d37b25a7ecb9ccdcf6f5dbf744ba58e6c"

ENV GIT_SHA=cad2239d37b25a7ecb9ccdcf6f5dbf744ba58e6c
ENV APP_VERSION=18.3.0
ENV PORT=3874

WORKDIR /app

EXPOSE 3874

USER 65532:65532

HEALTHCHECK --interval=15s --timeout=5s --start-period=45s --retries=5 \
    CMD ["/usr/local/bin/oneuptime-healthcheck"]

ENTRYPOINT ["/usr/local/bin/oneuptime"]
CMD ["--role", "probe"]
