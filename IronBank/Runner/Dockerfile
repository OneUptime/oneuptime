# OneUptime Runner (Rust) for Iron Bank
#
# Iron Bank (registry1.dso.mil) builds this file in its own pipeline, from the
# hardening_manifest.yaml beside it, without internet access: the image it
# ships must start from one of Iron Bank's own images, and anything else the
# build reads is a resource the manifest pins by digest or checksum. So the
# runner is not built here. hardening_manifest.yaml pins the runner image of a
# OneUptime release (rust/Dockerfile.runner), and this copies out of it the
# compiled `oneuptime-runner` binary, its JavaScript sandbox, pinned `kubectl`,
# Node.js and npm, which runbook steps run with, and custom CA certificates onto
# Iron Bank's Debian 12 slim image, the Debian the release is built on.
#
# A COPY --from brings files and nothing else, so everything else the
# release's Dockerfile sets is set again here: its Debian packages, its account
# `node` (1000:1000) with its home, npm's links, the labels the manifest cannot
# carry, the environment, the working directory, and the tini entrypoint.
# Tests/Ops/IronBankProjects.test.js holds them to rust/Dockerfile.runner,
# and Scripts/IronBank/PinRelease.js moves the release, its version and its
# commit together. IronBank/README.md describes the whole process.

ARG BASE_REGISTRY=registry1.dso.mil
ARG BASE_IMAGE=ironbank/opensource/debian/debian
ARG BASE_TAG=12-slim

# The release, a resource of hardening_manifest.yaml: Iron Bank's pipeline
# pulls it by digest and gives it this name before it builds.
FROM oneuptime/runner:18.3.0 AS release

FROM ${BASE_REGISTRY}/${BASE_IMAGE}:${BASE_TAG}

USER root

COPY --from=release /usr/local/share/ca-certificates /usr/local/share/ca-certificates
COPY --from=release /usr/local/bin/kubectl /usr/local/bin/kubectl
COPY --from=release /usr/local/bin/oneuptime-runner /usr/local/bin/oneuptime-runner
COPY --from=release /usr/local/bin/node /usr/local/bin/node
COPY --from=release /usr/local/lib/node_modules /usr/local/lib/node_modules

# A global Runner's JavaScript sandbox, as the release builds it: the launcher
# that starts each step's process as a user of its own (setuid root, run by the
# node group alone), its step side and the no-network filter that keeps that
# process off every socket (root's, runnable by all, never setuid). Their owners
# and modes are set again here, as the release's last stage sets them. The pinned
# release must be one that ships them (the first after 18.8.0).
COPY --from=release /usr/lib/oneuptime-runner /usr/lib/oneuptime-runner

# The release's Debian packages: what runbook steps run with (bash, curl, git,
# wget, ssh, archive tools), the libraries `node` links, and tini, the entrypoint.
# Iron Bank's pipeline reaches Debian's package repositories through its proxy
# and nothing else. Then the release's account and npm's links.
RUN apt-get update \
    && apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends bash bzip2 ca-certificates curl git libatomic1 libstdc++6 openssh-client procps tini unzip wget xz-utils \
    && update-ca-certificates \
    && groupadd --gid 1000 node \
    && useradd --uid 1000 --gid 1000 --create-home --shell /bin/bash node \
    && ln -s /usr/local/lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s /usr/local/lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

RUN chown 0:0 /usr/lib/oneuptime-runner \
    && chmod 0755 /usr/lib/oneuptime-runner \
    && chown 0:0 /usr/lib/oneuptime-runner/javascript-sandbox-step \
    && chmod 0755 /usr/lib/oneuptime-runner/javascript-sandbox-step \
    && chown 0:0 /usr/lib/oneuptime-runner/javascript-sandbox-no-network \
    && chmod 0755 /usr/lib/oneuptime-runner/javascript-sandbox-no-network \
    && chown 0:1000 /usr/lib/oneuptime-runner/javascript-sandbox \
    && chmod 4750 /usr/lib/oneuptime-runner/javascript-sandbox

# The release's labels that Iron Bank's schema does not let
# hardening_manifest.yaml carry.
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.revision="cad2239d37b25a7ecb9ccdcf6f5dbf744ba58e6c"

ENV GIT_SHA=cad2239d37b25a7ecb9ccdcf6f5dbf744ba58e6c
ENV APP_VERSION=18.3.0
ENV NODE_OPTIONS=--use-openssl-ca
ENV PORT=3875

WORKDIR /app

EXPOSE 3875

USER 1000:1000

# tini stays PID 1 and reaps zombie children spawned by bash/kubectl steps.
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/oneuptime-runner"]
