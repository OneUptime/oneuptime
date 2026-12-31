# OneUptime Probe (Rust) for Iron Bank
#
# Iron Bank (registry1.dso.mil) builds this file in its own pipeline, from the
# hardening_manifest.yaml beside it, without internet access: the image it
# ships must start from one of Iron Bank's own images, and anything else the
# build reads is a resource the manifest pins by digest or checksum. So the
# probe is not built here. hardening_manifest.yaml pins the probe image of a
# OneUptime release (rust/Dockerfile.probe), and this copies out of it the
# compiled `oneuptime`, `oneuptime-healthcheck` and `oneuptime-network-rights`
# binaries, the fping it builds from source and custom CA certificates onto
# Iron Bank's Debian 12 slim image, with zero Node.js, Playwright, or Chromium.
#
# A COPY --from brings files and nothing else, so everything else the
# release's Dockerfile sets is set again here: the Debian packages with what
# the probe starts and loads, the file capabilities of ping (cap_net_raw) and
# oneuptime-network-rights (cap_net_raw, and cap_net_bind_service for SNMP
# traps on UDP 162), the labels the manifest cannot carry, the environment, the
# healthcheck, the entrypoint, and the default CMD. The release is on
# distroless, which has the nonroot user 65532:65532 and no program with the
# setuid or setgid bit; this makes that user, and takes those bits away.
# Tests/Ops/IronBankProjects.test.js holds this to rust/Dockerfile.probe, and
# Scripts/IronBank/PinRelease.js moves the release, its version and its commit
# together. IronBank/README.md describes the whole process.

ARG BASE_REGISTRY=registry1.dso.mil
ARG BASE_IMAGE=ironbank/opensource/debian/debian
ARG BASE_TAG=12-slim

# The release, a resource of hardening_manifest.yaml: Iron Bank's pipeline
# pulls it by digest and gives it this name before it builds.
FROM oneuptime/probe:19.0.0 AS release

FROM ${BASE_REGISTRY}/${BASE_IMAGE}:${BASE_TAG}

USER root

COPY --from=release /usr/local/share/ca-certificates /usr/local/share/ca-certificates
COPY --from=release /usr/local/bin/oneuptime /usr/local/bin/oneuptime
COPY --from=release /usr/local/bin/oneuptime-healthcheck /usr/local/bin/oneuptime-healthcheck
COPY --from=release /usr/local/bin/oneuptime-network-rights /usr/local/bin/oneuptime-network-rights
COPY --from=release /usr/bin/fping /usr/bin/fping
COPY --from=release /usr/share/doc/fping/copyright /usr/share/doc/fping/copyright
COPY --from=release /usr/src/DataSecurityModel /usr/src/DataSecurityModel

# oneuptime-network-rights starts the probe with the rights to ping and to open
# ports below 1024. No program keeps the rights of another user or group (su,
# mount and the like). tcpdump runs the packet captures started from the
# dashboard. netbase has /etc/protocols, without which fping ends at once.
RUN apt-get update \
    && apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates iputils-ping libcap2-bin libgssapi-krb5-2 netbase tcpdump traceroute \
    && update-ca-certificates \
    && setcap cap_net_raw+p /usr/bin/ping \
    && find / -xdev -type f -perm /6000 -exec chmod a-s {} + \
    && setcap cap_net_raw,cap_net_bind_service+p /usr/local/bin/oneuptime-network-rights \
    && groupadd --gid 65532 --system nonroot \
    && useradd --uid 65532 --gid 65532 --system --no-create-home --shell /usr/sbin/nologin nonroot \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

# The release's labels that Iron Bank's schema does not let
# hardening_manifest.yaml carry.
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs/probe/custom-probe"
LABEL org.opencontainers.image.revision="f8623dbfa367822f14e5190d7f86c935ebf183b0"

ENV GIT_SHA=f8623dbfa367822f14e5190d7f86c935ebf183b0
ENV APP_VERSION=19.0.0
ENV PORT=3874
ENV SSL_CERT_DIR=/etc/ssl/certs

WORKDIR /app

EXPOSE 3874

USER 65532:65532

HEALTHCHECK --interval=15s --timeout=5s --start-period=45s --retries=5 \
    CMD ["/usr/local/bin/oneuptime-healthcheck"]

ENTRYPOINT ["/usr/local/bin/oneuptime-network-rights", "/usr/local/bin/oneuptime"]
CMD ["--role", "probe"]
