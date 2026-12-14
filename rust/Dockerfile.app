# The Rust app image: the `oneuptime` binary serving the App's backend roles
# (APP_ROLE: all, api, ingest, telemetry-writer, worker, critical-worker,
# status-page) in place of packages/App's Node server, with the React
# frontends built as packages/App/Dockerfile.tpl builds them and laid out
# where the Node image keeps them, so the binary serves them at the same
# addresses (rust/crates/ou-app).
#
#   docker build -f rust/Dockerfile.app -t oneuptime/app-rust \
#     --build-arg APP_VERSION=18.8.0 --build-arg GIT_SHA=$(git rev-parse HEAD) .
#
# Build from the repository root.

ARG NODE_IMAGE=public.ecr.aws/docker/library/node:26-alpine3.24
ARG RUST_IMAGE=mirror.gcr.io/library/rust:1.100-bookworm
ARG DISTROLESS_IMAGE=gcr.io/distroless/cc-debian12:nonroot
ARG POSTGRES_TOOLS_IMAGE=mirror.gcr.io/library/postgres:18-bookworm

# ---------------------------------------------------------------------------
# The frontends: packages/App/Dockerfile.tpl's base and community-build
# stages, up to the bundles, the docs' stylesheets and the vendored assets.
# Left out: the data-security model (FetchDataSecurityModel.js), which only
# the Node server reads, and compile-server, the Node server itself.
# ---------------------------------------------------------------------------
FROM ${NODE_IMAGE} AS frontends

RUN mkdir /tmp/npm && chmod 2777 /tmp/npm && chown 1000:1000 /tmp/npm \
    && npm config set cache /tmp/npm --global
RUN npm config set fetch-retries 5
RUN npm config set fetch-retry-mintimeout 20000
RUN npm config set fetch-retry-maxtimeout 60000
RUN npm config set foreground-scripts true
RUN npm config set install-links false --global
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1

RUN apk upgrade --no-cache \
    && apk add --no-cache bash curl \
    && apk add --no-cache --virtual .gyp python3 make g++
SHELL ["/bin/bash", "-c"]

RUN mkdir /usr/src
WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
COPY ./packages/Common /usr/src/Common
# mermaid for the docs and the blog, served under /oneuptime-assets/mermaid.
RUN node /usr/src/Common/Scripts/build-mermaid-browser.js
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    /usr/src/Common/Server/Static/Vendor \
    /usr/src/Common/Server/Static/Brand \
    /usr/src/Common/build/mermaid-browser

ENV PRODUCTION=true

WORKDIR /usr/src/app
COPY ./packages/App/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline \
    && rm -rf node_modules/aedes/examples

WORKDIR /usr/src/app/FeatureSet/Accounts
COPY ./packages/App/FeatureSet/Accounts/package*.json /usr/src/app/FeatureSet/Accounts/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

WORKDIR /usr/src/app/FeatureSet/Dashboard
COPY ./packages/App/FeatureSet/Dashboard/package*.json /usr/src/app/FeatureSet/Dashboard/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

WORKDIR /usr/src/app/FeatureSet/AdminDashboard
COPY ./packages/App/FeatureSet/AdminDashboard/package*.json /usr/src/app/FeatureSet/AdminDashboard/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

WORKDIR /usr/src/app/FeatureSet/StatusPage
COPY ./packages/App/FeatureSet/StatusPage/package*.json /usr/src/app/FeatureSet/StatusPage/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

WORKDIR /usr/src/app/FeatureSet/PublicDashboard
COPY ./packages/App/FeatureSet/PublicDashboard/package*.json /usr/src/app/FeatureSet/PublicDashboard/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

WORKDIR /usr/src/app/FeatureSet/BrowserRecorder
COPY ./packages/App/FeatureSet/BrowserRecorder/package*.json /usr/src/app/FeatureSet/BrowserRecorder/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

RUN apk del .gyp

WORKDIR /usr/src/app
ARG GIT_SHA
ARG APP_VERSION
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
COPY --chown=1000:1000 ./packages/App /usr/src/app
RUN npm run build-frontends:prod
RUN node /usr/src/Common/UI/esbuild-precompress.js --check \
    FeatureSet/Accounts/public/dist \
    FeatureSet/Dashboard/public/dist \
    FeatureSet/AdminDashboard/public/dist \
    FeatureSet/StatusPage/public/dist \
    FeatureSet/PublicDashboard/public/dist
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    FeatureSet/BrowserRecorder/public/dist
RUN npm run build-docs-css
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    FeatureSet/Docs/Static \
    FeatureSet/Docs/build/tailwind \
    FeatureSet/APIReference/build/tailwind

# Each frontend's page, rendered from its views/index.ejs with what Node
# fills in that does not change per request; the Rust app writes the
# environment into it for each request. And the docs' sidebar, from Nav.ts.
COPY ./rust/crates/ou-app/frontend/render-pages.js /usr/src/app/render-pages.js
RUN node -r ts-node/register/transpile-only render-pages.js /usr/src/app

# ---------------------------------------------------------------------------
# The binary, as rust/Dockerfile.oneuptime builds it.
# ---------------------------------------------------------------------------
FROM ${RUST_IMAGE} AS binary

WORKDIR /src
RUN apt-get update -qq && apt-get install -y -qq pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
COPY rust/ ./rust/
# ou-i18n compiles the server's locale files in, and ou-notifications Node's email
# templates.
COPY packages/Common/Server/Locales/ ./packages/Common/Server/Locales/
COPY packages/App/FeatureSet/Notification/Templates/ ./packages/App/FeatureSet/Notification/Templates/
WORKDIR /src/rust
ARG CARGO_BUILD_JOBS=8
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/rust/target \
    cargo build --release --bin oneuptime --bin oneuptime-healthcheck \
    && cp target/release/oneuptime target/release/oneuptime-healthcheck /usr/local/bin/

# ---------------------------------------------------------------------------
# pg_dump and pg_restore 16, 17 and 18, for Admin Dashboard > Settings >
# Backups: pg_dump must be at least as new as the server it dumps, so one set
# per PostgreSQL major a server may run, as packages/App/Dockerfile.tpl
# installs Alpine's. These are Debian's, from PostgreSQL's own apt repository,
# which the postgres image has: in /usr/lib/postgresql/<major>/bin, where
# ee/Server/Backup/Postgres/PostgresTools.ts looks for them too. Each is
# copied with the libraries it loads onto distroless, as
# rust/Dockerfile.oneuptime copies ping, but for those distroless has
# (glibc's, libgcc's, libstdc++ and OpenSSL), which stay as it has them: the
# binary loads them as well.
# ---------------------------------------------------------------------------
FROM ${POSTGRES_TOOLS_IMAGE} AS postgres-tools

RUN set -eu; \
    apt-get update -qq; \
    apt-get install -y -qq --no-install-recommends postgresql-client-16 postgresql-client-17; \
    rm -rf /var/lib/apt/lists/*; \
    for major in 16 17 18; do \
      for tool in pg_dump pg_restore; do \
        bin="/usr/lib/postgresql/$major/bin/$tool"; \
        mkdir -p "/out$(dirname "$bin")"; \
        cp "$bin" "/out$bin"; \
        for lib in $(ldd "$bin" | awk '$3 ~ /^\// { print $3 }'); do \
          case "$lib" in \
            */libc.so.*|*/libm.so.*|*/libdl.so.*|*/libpthread.so.*|*/librt.so.*|*/libresolv.so.*) continue ;; \
            */libgcc_s.so.*|*/libstdc++.so.*|*/libssl.so.*|*/libcrypto.so.*) continue ;; \
          esac; \
          mkdir -p "/out$(dirname "$lib")"; \
          cp -L "$lib" "/out$lib"; \
        done; \
      done; \
    done

# ---------------------------------------------------------------------------
# The image: the binary, and what it serves where the Node image keeps it.
# ---------------------------------------------------------------------------
FROM ${DISTROLESS_IMAGE} AS runtime

ARG GIT_SHA
ARG APP_VERSION
LABEL org.opencontainers.image.title="OneUptime App (Rust)"
LABEL org.opencontainers.image.description="OneUptime core application server, in Rust: dashboard API, workers, and telemetry ingestion."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"

COPY --from=binary /usr/local/bin/oneuptime /usr/local/bin/oneuptime
COPY --from=binary /usr/local/bin/oneuptime-healthcheck /usr/local/bin/oneuptime-healthcheck

# pg_dump and pg_restore 16, 17 and 18, with their libraries.
COPY --from=postgres-tools /out/ /

# The frontends: their built files and rendered pages.
COPY --from=frontends /usr/src/app/FeatureSet/Accounts/public /usr/src/app/FeatureSet/Accounts/public
COPY --from=frontends /usr/src/app/FeatureSet/Accounts/views /usr/src/app/FeatureSet/Accounts/views
COPY --from=frontends /usr/src/app/FeatureSet/Dashboard/public /usr/src/app/FeatureSet/Dashboard/public
COPY --from=frontends /usr/src/app/FeatureSet/Dashboard/views /usr/src/app/FeatureSet/Dashboard/views
COPY --from=frontends /usr/src/app/FeatureSet/AdminDashboard/public /usr/src/app/FeatureSet/AdminDashboard/public
COPY --from=frontends /usr/src/app/FeatureSet/AdminDashboard/views /usr/src/app/FeatureSet/AdminDashboard/views
COPY --from=frontends /usr/src/app/FeatureSet/StatusPage/public /usr/src/app/FeatureSet/StatusPage/public
COPY --from=frontends /usr/src/app/FeatureSet/StatusPage/views /usr/src/app/FeatureSet/StatusPage/views
COPY --from=frontends /usr/src/app/FeatureSet/PublicDashboard/public /usr/src/app/FeatureSet/PublicDashboard/public
COPY --from=frontends /usr/src/app/FeatureSet/PublicDashboard/views /usr/src/app/FeatureSet/PublicDashboard/views
# The session-replay recorder, for the telemetry routes that serve it.
COPY --from=frontends /usr/src/app/FeatureSet/BrowserRecorder/public /usr/src/app/FeatureSet/BrowserRecorder/public
# The docs and the API reference.
COPY --from=frontends /usr/src/app/FeatureSet/Docs/Content /usr/src/app/FeatureSet/Docs/Content
COPY --from=frontends /usr/src/app/FeatureSet/Docs/Locales /usr/src/app/FeatureSet/Docs/Locales
COPY --from=frontends /usr/src/app/FeatureSet/Docs/Static /usr/src/app/FeatureSet/Docs/Static
COPY --from=frontends /usr/src/app/FeatureSet/Docs/build /usr/src/app/FeatureSet/Docs/build
COPY --from=frontends /usr/src/app/FeatureSet/Docs/nav.json /usr/src/app/FeatureSet/Docs/nav.json
COPY --from=frontends /usr/src/app/FeatureSet/APIReference/Static /usr/src/app/FeatureSet/APIReference/Static
COPY --from=frontends /usr/src/app/FeatureSet/APIReference/build /usr/src/app/FeatureSet/APIReference/build
# /oneuptime-assets: vendored fonts, highlighter and Tailwind, the brand's
# images, and mermaid.
COPY --from=frontends /usr/src/Common/Server/Static /usr/src/Common/Server/Static
COPY --from=frontends /usr/src/Common/build/mermaid-browser /usr/src/Common/build/mermaid-browser

# What /install serves, where the Node image keeps it.
COPY ./LICENSE ./NOTICE /usr/src/
COPY ./agents/CephAgent /usr/src/agents/CephAgent
COPY ./agents/DatabaseAgent /usr/src/agents/DatabaseAgent
COPY ./agents/DockerAgent /usr/src/agents/DockerAgent
COPY ./agents/DockerSwarmAgent /usr/src/agents/DockerSwarmAgent
COPY ./agents/HostAIAgent /usr/src/agents/HostAIAgent
COPY ./agents/OpenStackAgent /usr/src/agents/OpenStackAgent
COPY ./agents/PodmanAgent /usr/src/agents/PodmanAgent
COPY ./agents/ProxmoxAgent /usr/src/agents/ProxmoxAgent
COPY ./agents/StorageArrayAgent /usr/src/agents/StorageArrayAgent
COPY ./agents/VMwareAgent /usr/src/agents/VMwareAgent
COPY ./agents/XcpNgAgent /usr/src/agents/XcpNgAgent
COPY ./HelmChart/Public/kubernetes-agent/troubleshoot.sh /usr/src/HelmChart/Public/kubernetes-agent/troubleshoot.sh
COPY ./HelmChart/AirGap/install.sh /usr/src/HelmChart/AirGap/install.sh
COPY ./HelmChart/Public/diagnose.sh /usr/src/HelmChart/Public/diagnose.sh
COPY ./packages/CLI/Install /usr/src/packages/CLI/Install
COPY ./packages/Probe/Install /usr/src/packages/Probe/Install
COPY ./packages/Runner/Install /usr/src/packages/Runner/Install

WORKDIR /usr/src/app
ENV GIT_SHA=${GIT_SHA} \
    APP_VERSION=${APP_VERSION} \
    ONEUPTIME_FILES_ROOT=/usr/src \
    PORT=3002 \
    APP_ROLE=all
EXPOSE 3002
USER nonroot:nonroot
# Docker's health check (the image has no shell or curl): exits 0 when
# /status/ready answers 2xx on PORT.
HEALTHCHECK --interval=15s --timeout=10s --start-period=20m --retries=10 \
    CMD ["/usr/local/bin/oneuptime-healthcheck"]
ENTRYPOINT ["/usr/local/bin/oneuptime"]
