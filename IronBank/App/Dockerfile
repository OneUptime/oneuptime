# OneUptime App (Enterprise Edition, Rust) for Iron Bank
#
# Iron Bank (registry1.dso.mil) builds this file in its own pipeline, from the
# hardening_manifest.yaml beside it, without internet access: the image it
# ships must start from one of Iron Bank's own images, and anything else the
# build reads is a resource the manifest pins by digest or checksum. So the App
# is not built here. hardening_manifest.yaml pins the Enterprise Edition image
# of a OneUptime release (rust/Dockerfile.app, --target enterprise), and this
# copies its compiled `oneuptime` and `oneuptime-healthcheck` binaries, the
# bundled PostgreSQL client tools, and `/usr/src` (pre-rendered frontends,
# docs, and agent installers) onto Iron Bank's Debian 12 slim base image. The
# binaries and the tools are Debian 12's builds (glibc), whatever Debian the
# release's own base is, with zero Node.js, npm, or TypeScript at runtime.
#
# The Enterprise Edition is the only edition on Iron Bank. Production use of it
# needs an Enterprise license (ee/LICENSE). Without one it runs a 14-day
# trial, for evaluation; after that the enterprise features stop and core
# monitoring carries on, and a license activated later turns them back on
# without a restart.
#
# A COPY --from brings files and nothing else, so everything else the
# release's runtime and enterprise stages set is set again here: the Debian
# runtime libraries for PostgreSQL tools, CA certificates, numeric nonroot user
# 1000:1000, the labels the manifest cannot carry, the environment, the
# healthcheck, and the entrypoint.
# Tests/Ops/IronBankApp.test.js holds them to rust/Dockerfile.app, and
# Scripts/IronBank/PinRelease.js moves the release, its version and its commit
# together. IronBank/README.md describes the whole process.

ARG BASE_REGISTRY=registry1.dso.mil
ARG BASE_IMAGE=ironbank/opensource/debian/debian
ARG BASE_TAG=12-slim

# The release, a resource of hardening_manifest.yaml: Iron Bank's pipeline
# pulls it by digest and gives it this name before it builds.
FROM oneuptime/app:enterprise-19.0.0 AS release

FROM ${BASE_REGISTRY}/${BASE_IMAGE}:${BASE_TAG}

USER root

# ca-certificates for outbound TLS; libgssapi-krb5-2, libldap-2.5-0, liblz4-1,
# and libzstd1 for the PostgreSQL 16/17/18 pg_dump and pg_restore binaries
# copied from the release (PGDG's libpq.so.5 is copied from the release below
# because Debian 12's libpq5 is PostgreSQL 15 and lacks PG 17/18 symbols); and
# numeric nonroot 1000:1000, the user rust/Dockerfile.app runs as, with the
# telemetry write-ahead log's directory (TELEMETRY_WAL_DIR) its own, as there.
# Iron Bank's pipeline reaches Debian's repositories through its proxy and
# nothing else.
RUN apt-get update \
    && apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates libgssapi-krb5-2 libldap-2.5-0 liblz4-1 libzstd1 \
    && update-ca-certificates \
    && groupadd --gid 1000 --system nonroot \
    && useradd --uid 1000 --gid 1000 --system --no-create-home --shell /usr/sbin/nologin nonroot \
    && mkdir -p /var/lib/oneuptime/telemetry-wal \
    && chown -R 1000:1000 /var/lib/oneuptime \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

COPY --from=release /usr/local/bin/oneuptime /usr/local/bin/oneuptime
COPY --from=release /usr/local/bin/oneuptime-healthcheck /usr/local/bin/oneuptime-healthcheck
COPY --from=release /usr/lib/postgresql /usr/lib/postgresql
COPY --from=release /lib/*-linux-gnu/libpq.so.5 /usr/lib/
COPY --from=release /usr/src /usr/src

# The release's labels that Iron Bank's schema does not let
# hardening_manifest.yaml carry. Scripts/GHA/check_app_image_edition.sh reads
# com.oneuptime.edition.
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.revision="f8623dbfa367822f14e5190d7f86c935ebf183b0"
LABEL com.oneuptime.edition="enterprise"

ENV APP_VERSION=19.0.0
ENV GIT_SHA=f8623dbfa367822f14e5190d7f86c935ebf183b0
ENV ONEUPTIME_FILES_ROOT=/usr/src
ENV PORT=3002
ENV APP_ROLE=all
# The Enterprise marker: the Enterprise server refuses to boot without its
# Enterprise module instead of silently running as the Community Edition.
ENV ONEUPTIME_EDITION=enterprise
# Deprecated, and true here to agree with the image.
ENV IS_ENTERPRISE_EDITION=true

WORKDIR /usr/src/app

EXPOSE 3002

USER 1000:1000

HEALTHCHECK --interval=15s --timeout=10s --start-period=20m --retries=10 \
    CMD ["/usr/local/bin/oneuptime-healthcheck"]

ENTRYPOINT ["/usr/local/bin/oneuptime"]
