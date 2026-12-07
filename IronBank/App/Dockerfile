# OneUptime App (Enterprise Edition) for Iron Bank
#
# Iron Bank (registry1.dso.mil) builds this file in its own pipeline, from the
# hardening_manifest.yaml beside it, without internet access: the image it
# ships must start from one of Iron Bank's own images, and anything else the
# build reads is a resource the manifest pins by digest or checksum. So the App
# is not built here. hardening_manifest.yaml pins the Enterprise Edition image
# of a OneUptime release (packages/App/Dockerfile.tpl, --target enterprise),
# and this copies its /usr/src - the App, Common, ee/ and the frontend bundles,
# already pruned to what the App runs - onto Iron Bank's Node.js 26 image. Both
# are Node.js 26 on Alpine 3.24 (musl), so the native modules the release built
# load here unchanged.
#
# The Enterprise Edition is the only edition on Iron Bank. Production use of it
# needs an Enterprise license (ee/LICENSE). Without one it runs a 14-day
# trial, for evaluation; after that the enterprise features stop and core
# monitoring carries on, and a license activated later turns them back on
# without a restart (packages/Common/Server/Enterprise/EnterpriseEdition.ts).
#
# A COPY --from brings files and nothing else, so everything else the
# release's runtime and enterprise stages set is set again here: bash, curl and
# the PostgreSQL clients, npm's cache directory, the labels the manifest cannot
# carry, the environment, the user and the start command.
# Tests/Ops/IronBankApp.test.js holds them to packages/App/Dockerfile.tpl, and
# Scripts/IronBank/PinRelease.js moves the release, its version and its commit
# together. IronBank/README.md describes the whole process.

ARG BASE_REGISTRY=registry1.dso.mil
ARG BASE_IMAGE=ironbank/opensource/nodejs/nodejs26
ARG BASE_TAG=26.13.0-npm12-yarn4-slim

# The release, a resource of hardening_manifest.yaml: Iron Bank's pipeline
# pulls it by digest and gives it this name before it builds.
FROM oneuptime/app:enterprise-18.3.0 AS release

# The release without its tests, which no image runs: one of Common's test
# fixtures (an SVG data URI with a script in it) is what ClamAV calls
# phishing, and Iron Bank's pipeline fails an image on any ClamAV detection.
# And without Data Security's names-and-addresses model, which comes from the
# manifest's resources instead (below), so no layer carries it twice. Removed
# in a stage of its own, so that no layer of this image carries them.
FROM release AS shipped
USER root
RUN rm -rf /usr/src/Common/Tests /usr/src/app/Tests /usr/src/DataSecurityModel

FROM ${BASE_REGISTRY}/${BASE_IMAGE}:${BASE_TAG}

USER root

# bash: the Helm chart's migrate job waits for PostgreSQL in this image with
# bash's /dev/tcp. curl: the release's runtime stage installs it too, and
# Tests/Ops/AppImageRuntime.test.js reaches the App through it. The PostgreSQL
# clients: pg_dump and pg_restore for Admin Dashboard > Settings > Backups, one
# set per PostgreSQL major a server may run, as the release's enterprise stage
# installs them. Iron Bank's pipeline reaches Alpine's package repositories
# through its proxy and nothing else, so everything that is not an Alpine
# package comes from the release. libatomic: Iron Bank's Node.js image copies
# node out of Node's official image without it, and node does not start
# without libatomic.so.1 (the release's base image is Node's, which has it).
# /tmp/npm is npm's cache, writable by the node user, as in the release: the
# Helm chart's migrate job runs `npm run migrate`.
RUN apk upgrade --no-cache \
    && apk add --no-cache bash curl \
    && apk add --no-cache libatomic \
    && apk add --no-cache postgresql16-client postgresql17-client postgresql18-client \
    && mkdir /tmp/npm \
    && chmod 2777 /tmp/npm \
    && chown 1000:1000 /tmp/npm \
    && npm config set cache /tmp/npm --global

COPY --from=shipped /usr/src /usr/src

# Data Security's names-and-addresses model, which the workers run inside the
# scanner: resources of hardening_manifest.yaml, which Iron Bank's pipeline
# downloads from the revision they pin and checks against their sha256 before
# it builds - the same files, from the same URLs, as the release's build
# fetches and checks (Scripts/Docker/FetchDataSecurityModel.js) - put where
# the scanner reads them.
COPY data-security-model_quantized.onnx /usr/src/DataSecurityModel/model_quantized.onnx
COPY data-security-vocab.txt /usr/src/DataSecurityModel/vocab.txt
COPY data-security-config.json /usr/src/DataSecurityModel/config.json
COPY data-security-README.md /usr/src/DataSecurityModel/README.md

# The release's labels that Iron Bank's schema does not let
# hardening_manifest.yaml carry. Scripts/GHA/check_app_image_edition.sh reads
# com.oneuptime.edition.
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.revision="cad2239d37b25a7ecb9ccdcf6f5dbf744ba58e6c"
LABEL com.oneuptime.edition="enterprise"

ENV PRODUCTION=true
ENV APP_VERSION=18.3.0
ENV GIT_SHA=cad2239d37b25a7ecb9ccdcf6f5dbf744ba58e6c
# The Enterprise loader's image marker (packages/App/Utils/EnterpriseLoader.ts):
# ee/ must load, and the App refuses to boot when it cannot, instead of
# silently running as the Community Edition.
ENV ONEUPTIME_EDITION=enterprise
# Deprecated, and true here to agree with the image.
ENV IS_ENTERPRISE_EDITION=true

WORKDIR /usr/src/app

EXPOSE 3002

USER node

# The release's start command: sh sizes node's heap to the container's memory
# limit and execs node, so node is the container's only process, and node runs
# Index.js, the JavaScript the release compiled from its TypeScript (see the
# enterprise stage of packages/App/Dockerfile.tpl). So the pinned release must
# be one that ships it: Scripts/IronBank/PinRelease.js refuses a release whose
# own start command runs another file (one that ran Index.ts through ts-node).
CMD [ "sh", "-c", "heap=8096; found=0; for file in \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)/memory.max\" /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do limit=$(cat \"$file\" 2>/dev/null); case $limit in ''|*[!0-9]*|????????????????*) ;; *) found=1; heap=$((limit / 1048576 * 3 / 4)); [ $heap -ge 256 ] || heap=256; case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) [ $heap -le 8096 ] || heap=8096 ;; *) max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap ;; esac; break ;; esac; done; if [ $found -eq 0 ]; then case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) ;; *) heap=$NODE_MAX_HEAP_MB; [ $heap -ge 256 ] || heap=256 ;; esac; fi; export NODE_OPTIONS=\"--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --no-node-snapshot --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js" ]
