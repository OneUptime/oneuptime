# The Rust app image: the `oneuptime` binary serving the App's backend roles
# (APP_ROLE: all, api, ingest, telemetry-writer, worker, critical-worker,
# status-page) in place of packages/App's Node server, with the React
# frontends built as packages/App/Dockerfile.tpl builds them and laid out
# where the Node image keeps them, so the binary serves them at the same
# addresses (rust/crates/ou-app).
#
# Both editions come out of this one file, as they come out of
# packages/App/Dockerfile.tpl:
#
#   --target community    the Community Edition: the server built from rust/,
#                         and nothing from ee/. It is the LAST stage, so it is
#                         also what a plain `docker build` produces.
#   --target enterprise   the Enterprise Edition: the server built from
#                         ee/Rust's workspace (licensed under ee/LICENSE),
#                         which links the Enterprise crates in, with the
#                         Dashboard and Admin Dashboard bundles rebuilt to
#                         include the Enterprise UI.
#
# Scripts/GHA/build_docker_images.sh builds both, as it does any Dockerfile
# with a stage named exactly "enterprise".
#
#   docker build -f rust/Dockerfile.app -t oneuptime/app-rust \
#     --build-arg APP_VERSION=18.8.0 --build-arg GIT_SHA=$(git rev-parse HEAD) .
#
# Build from the repository root.
#
# The server is compiled on Debian 12, and its PostgreSQL tools are Debian 12's,
# though it runs on Debian 13's distroless: IronBank/App puts the same files on
# Debian 12, whose glibc is older.

ARG RUST_IMAGE=mirror.gcr.io/library/rust:1.100-bookworm
ARG DISTROLESS_IMAGE=gcr.io/distroless/cc-debian13:nonroot
# The Debian that distroless is made of, for its newer libraries.
ARG DEBIAN_IMAGE=mirror.gcr.io/library/debian:trixie-slim
ARG POSTGRES_TOOLS_IMAGE=mirror.gcr.io/library/postgres:18-bookworm

# ---------------------------------------------------------------------------
# The frontends: packages/App/Dockerfile.tpl's base and community-build
# stages, up to the bundles, the docs' stylesheets, the vendored assets, and
# Data Security's pinned names-and-addresses NER model (/usr/src/DataSecurityModel).
# Left out: compile-server, the Node server itself.
# The base image is named here rather than through an ARG, so
# build_docker_images.sh can pull it from Docker Hub in its place.
# ---------------------------------------------------------------------------
FROM public.ecr.aws/docker/library/node:26-alpine3.24 AS frontends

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
# Data Security's local names-and-addresses NER model (ou-data-classifier::ner_model):
# fetched from the revision name_address_model.json pins and checked against each
# file's exact byte size and SHA-256 (any mismatch stops the build), into
# /usr/src/DataSecurityModel. Before Common's sources so code edits do not re-fetch.
COPY ./rust/crates/ou-data-classifier/src/ner_model/name_address_model.json /tmp/NameAddressModel.json
COPY ./Scripts/Docker/FetchDataSecurityModel.js /tmp/FetchDataSecurityModel.js
RUN node /tmp/FetchDataSecurityModel.js --manifest /tmp/NameAddressModel.json \
    && rm /tmp/FetchDataSecurityModel.js /tmp/NameAddressModel.json
WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
COPY ./packages/Common /usr/src/Common
# mermaid for the docs and the blog, served under /oneuptime-assets/mermaid.
RUN node /usr/src/Common/Scripts/build-mermaid-browser.js
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    /usr/src/Common/Static/Vendor \
    /usr/src/Common/Static/Brand \
    /usr/src/Common/build/mermaid-browser

ENV PRODUCTION=true

WORKDIR /usr/src/app
COPY ./packages/App/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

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
# The Community bundles must not contain the Enterprise UI.
RUN if grep -rlF -e ONEUPTIME_EE_DASHBOARD_PLUGIN_v1 -e ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1 FeatureSet/Dashboard/public/dist FeatureSet/AdminDashboard/public/dist; then \
        echo "The Community Edition bundles listed above contain the Enterprise UI." >&2; \
        exit 1; \
    fi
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
# The frontends with the Enterprise UI: the Dashboard and the Admin Dashboard
# rebuilt with ee/'s plugins, as packages/App/Dockerfile.tpl's
# enterprise-build stage rebuilds them, and their pages rendered again for
# the rebuilt bundles.
# ---------------------------------------------------------------------------
FROM frontends AS enterprise-frontends
# ee/package.json links Common and App as file:../packages/{Common,App} (the
# repository layout). Recreate that layout, so ee's node_modules/{Common,App}
# resolve to /usr/src/Common and /usr/src/app.
RUN mkdir -p /usr/src/packages \
    && ln -s ../Common /usr/src/packages/Common \
    && ln -s ../app /usr/src/packages/App
WORKDIR /usr/src/ee
COPY ./ee/package*.json /usr/src/ee/
# --ignore-scripts: without it npm also runs the lifecycle scripts of the
# linked Common and App packages, as root. ee's own dependencies need none.
RUN --mount=type=cache,target=/tmp/npm npm ci --ignore-scripts --prefer-offline
# .dockerignore keeps ee's tests, build output and any key material out.
COPY ./ee /usr/src/ee
WORKDIR /usr/src/app
# ONEUPTIME_EDITION=enterprise turns a missing ee plugin into a build error
# instead of a quiet Community bundle, and puts the edition into the service
# worker's cache version, so browsers drop Community assets after a switch.
RUN ONEUPTIME_EDITION=enterprise bash scripts/frontend-run.sh FeatureSet/Dashboard build \
    && ONEUPTIME_EDITION=enterprise bash scripts/frontend-run.sh FeatureSet/AdminDashboard build
# A broken alias would fall back to the Community UI without any error. Each
# ee plugin exports a sentinel string: refuse an Enterprise image whose
# bundles do not contain it.
RUN grep -rqF ONEUPTIME_EE_DASHBOARD_PLUGIN_v1 FeatureSet/Dashboard/public/dist \
    || { echo "The Dashboard bundle does not contain the Enterprise UI: ONEUPTIME_EE_DASHBOARD_PLUGIN_v1 is not in FeatureSet/Dashboard/public/dist." >&2; exit 1; }
RUN grep -rqF ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1 FeatureSet/AdminDashboard/public/dist \
    || { echo "The Admin Dashboard bundle does not contain the Enterprise UI: ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1 is not in FeatureSet/AdminDashboard/public/dist." >&2; exit 1; }
RUN node /usr/src/Common/UI/esbuild-precompress.js --check \
    FeatureSet/Dashboard/public/dist \
    FeatureSet/AdminDashboard/public/dist
# The rebuild emptied both dists and named their entry scripts and
# stylesheets anew, so the pages rendered for the Community bundles would
# load files that are gone, and draw blank pages: render them again.
RUN node -r ts-node/register/transpile-only render-pages.js /usr/src/app

# ---------------------------------------------------------------------------
# The Community server.
# ---------------------------------------------------------------------------
FROM ${RUST_IMAGE} AS binary

WORKDIR /src
RUN apt-get update -qq && apt-get install -y -qq pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
# The telemetry write-ahead log's directory (TELEMETRY_WAL_DIR), which the
# runtime stage gives the app's user (#14872).
RUN mkdir -p /var/lib/oneuptime/telemetry-wal
# Cargo's settings for rust/ and ee/Rust/.
COPY .cargo/ ./.cargo/
COPY rust/ ./rust/
WORKDIR /src/rust
ARG CARGO_BUILD_JOBS=8
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/rust/target \
    cargo build --release --locked --bin oneuptime --bin oneuptime-healthcheck \
    && cp target/release/oneuptime target/release/oneuptime-healthcheck /usr/local/bin/

# ---------------------------------------------------------------------------
# pg_dump and pg_restore 16, 17 and 18, for Admin Dashboard > Settings >
# Backups: pg_dump must be at least as new as the server it dumps, so one set
# per PostgreSQL major a server may run, as packages/App/Dockerfile.tpl
# installs Alpine's. These are Debian's, from PostgreSQL's own apt repository,
# which the postgres image has: in /usr/lib/postgresql/<major>/bin, where
# ee/Rust/ou-ee/src/postgres_tools.rs looks for them too. Each is
# copied with the libraries it loads onto distroless, but for those distroless
# has (glibc's, libgcc's, libstdc++, OpenSSL, zlib and zstd), which stay as it
# has them. They go into /usr/lib: distroless has /lib as a link to it, and a
# COPY of a directory onto a link fails.
#
# libpq, through which they all talk to a server, is compiled here, from the
# source of the same packages. Theirs can sign in with Kerberos and look things
# up in LDAP as well, and loads 18 more libraries for it. A backup needs
# neither, and a scanner finds vulnerabilities in those libraries (#22128).
# ---------------------------------------------------------------------------
FROM ${POSTGRES_TOOLS_IMAGE} AS postgres-tools

RUN set -eu; \
    sed 's/^deb /deb-src /' /etc/apt/sources.list.d/pgdg.list > /etc/apt/sources.list.d/pgdg-source.list; \
    apt-get update -qq; \
    apt-get install -y -qq --no-install-recommends \
      liblz4-1 postgresql-client-16 postgresql-client-17 "postgresql-client-$PG_MAJOR" \
      bison build-essential flex libssl-dev; \
    cd /usr/src; \
    apt-get source -qq "postgresql-$PG_MAJOR"; \
    rm -rf /var/lib/apt/lists/*; \
    cd "postgresql-$PG_MAJOR-"*/; \
    eval "$(DEB_BUILD_MAINT_OPTIONS=hardening=+all dpkg-buildflags --export=sh)"; \
    ./configure --quiet --with-ssl=openssl --without-icu --without-readline --without-zlib; \
    make -s -j "$(nproc)" -C src/interfaces/libpq all; \
    strip --strip-unneeded -o "$(readlink -f /usr/lib/*-linux-gnu/libpq.so.5)" src/interfaces/libpq/libpq.so.5

RUN set -eu; \
    for major in 16 17 18; do \
      for tool in pg_dump pg_restore; do \
        bin="/usr/lib/postgresql/$major/bin/$tool"; \
        mkdir -p "/out$(dirname "$bin")"; \
        cp "$bin" "/out$bin"; \
        for lib in $(ldd "$bin" | awk '$3 ~ /^\// { print $3 }'); do \
          case "$lib" in \
            */libc.so.*|*/libm.so.*|*/libdl.so.*|*/libpthread.so.*|*/librt.so.*|*/libresolv.so.*) continue ;; \
            */libgcc_s.so.*|*/libstdc++.so.*|*/libssl.so.*|*/libcrypto.so.*) continue ;; \
            */libz.so.*|*/libzstd.so.*) continue ;; \
          esac; \
          dir="$(realpath "$(dirname "$lib")")"; \
          mkdir -p "/out$dir"; \
          cp -L "$lib" "/out$dir/"; \
        done; \
      done; \
    done

# The records of the packages those files are of, where distroless keeps its
# own, so that a scanner knows what is in the image, and their licences. libpq
# goes with the tools it shares its source with.
RUN set -eu; \
    cd /out; \
    files="$(find usr -type f)"; \
    records=var/lib/dpkg/status.d; \
    mkdir -p "$records"; \
    for file in $files; do \
      package="$(dpkg -S "/$file")"; \
      package="${package%%:*}"; \
      if [ "$package" = libpq5 ]; then package="postgresql-client-$PG_MAJOR"; fi; \
      mkdir -p "usr/share/doc/$package"; \
      cp "/usr/share/doc/$package/copyright" "usr/share/doc/$package/copyright"; \
      dpkg -s "$package" > "$records/$package"; \
      md5sum "$file" >> "$records/$package.md5sums"; \
    done

# ---------------------------------------------------------------------------
# The Enterprise server: ee/Rust's workspace, which depends on rust/'s crates
# by path, so it builds beside the sources the Community server built from,
# into the same target directory, where it finds the crates the two share
# already compiled. Its binary takes the Community one's place, so both
# images start the same command.
# ---------------------------------------------------------------------------
FROM binary AS enterprise-binary

COPY ee/Rust/ /src/ee/Rust/
WORKDIR /src/ee/Rust
ARG ENTERPRISE_BIN=oneuptime-enterprise
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/rust/target \
    CARGO_TARGET_DIR=/src/rust/target cargo build --release --locked --bin "${ENTERPRISE_BIN}" \
    && cp "/src/rust/target/release/${ENTERPRISE_BIN}" /usr/local/bin/oneuptime

# ---------------------------------------------------------------------------
# The base of both editions' images, and those of its libraries that Debian has
# a newer version of, such as OpenSSL's after a fix. Distroless itself is built
# again now and then, so without them a fix would wait for that; with them it
# is in the image the next time this is built (#22177).
# ---------------------------------------------------------------------------
FROM ${DISTROLESS_IMAGE} AS distroless

FROM ${DEBIAN_IMAGE} AS newer-libraries
COPY --from=distroless /var/lib/dpkg/status.d /distroless
COPY ./Scripts/Docker/NewerDebianLibraries.sh /tmp/NewerDebianLibraries.sh
RUN sh /tmp/NewerDebianLibraries.sh /distroless /newer

# ---------------------------------------------------------------------------
# What both editions' images share: the health check, and what the server
# serves where the Node image keeps it. Each edition adds its server, and its
# Dashboard and Admin Dashboard: their bundles and the pages that load them,
# from the one stage that built both.
# ---------------------------------------------------------------------------
FROM distroless AS runtime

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

COPY --from=newer-libraries /newer/ /
COPY --from=binary /usr/local/bin/oneuptime-healthcheck /usr/local/bin/oneuptime-healthcheck

# Where Docker Compose mounts the telemetry-wal volume (TELEMETRY_WAL_DIR), the
# app's user's: a new volume takes the ownership of the directory it is
# mounted on, so the app can write its telemetry write-ahead log there (#14872).
COPY --from=binary --chown=1000:1000 /var/lib/oneuptime /var/lib/oneuptime

# pg_dump and pg_restore 16, 17 and 18, with their libraries.
COPY --from=postgres-tools /out/ /

# The frontends: their built files and rendered pages (the Dashboard and the
# Admin Dashboard come with each edition).
COPY --from=frontends /usr/src/app/FeatureSet/Accounts/public /usr/src/app/FeatureSet/Accounts/public
COPY --from=frontends /usr/src/app/FeatureSet/Accounts/views /usr/src/app/FeatureSet/Accounts/views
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
COPY --from=frontends /usr/src/app/FeatureSet/APIReference/Locales /usr/src/app/FeatureSet/APIReference/Locales
COPY --from=frontends /usr/src/app/FeatureSet/APIReference/Static /usr/src/app/FeatureSet/APIReference/Static
COPY --from=frontends /usr/src/app/FeatureSet/APIReference/build /usr/src/app/FeatureSet/APIReference/build
# /oneuptime-assets: vendored fonts, highlighter and Tailwind, the brand's
# images, and mermaid.
COPY --from=frontends /usr/src/Common/Static /usr/src/Common/Static
COPY --from=frontends /usr/src/Common/build/mermaid-browser /usr/src/Common/build/mermaid-browser
# Data Security's pinned local names-and-addresses NER model.
COPY --from=frontends /usr/src/DataSecurityModel /usr/src/DataSecurityModel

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
COPY ./Install/CLI /usr/src/Install/CLI
COPY ./Install/Probe /usr/src/Install/Probe
COPY ./Install/Runner /usr/src/Install/Runner

WORKDIR /usr/src/app
ENV GIT_SHA=${GIT_SHA} \
    APP_VERSION=${APP_VERSION} \
    ONEUPTIME_FILES_ROOT=/usr/src \
    PORT=3002 \
    APP_ROLE=all
EXPOSE 3002
# The uid and gid the Node.js image ran as (USER node): installations gave that
# user the files that hold their keys (chown 1000, mode 400), as the hardening
# guide says to (#17341).
USER 1000:1000
# Docker's health check (the image has no shell or curl): exits 0 when
# /status/ready answers 2xx on PORT.
HEALTHCHECK --interval=15s --timeout=10s --start-period=20m --retries=10 \
    CMD ["/usr/local/bin/oneuptime-healthcheck"]
ENTRYPOINT ["/usr/local/bin/oneuptime"]

# ---------------------------------------------------------------------------
# enterprise: the Enterprise Edition image (--target enterprise).
# ---------------------------------------------------------------------------
FROM runtime AS enterprise
COPY --from=enterprise-binary /usr/local/bin/oneuptime /usr/local/bin/oneuptime
COPY --from=enterprise-frontends /usr/src/app/FeatureSet/Dashboard/public /usr/src/app/FeatureSet/Dashboard/public
COPY --from=enterprise-frontends /usr/src/app/FeatureSet/Dashboard/views /usr/src/app/FeatureSet/Dashboard/views
COPY --from=enterprise-frontends /usr/src/app/FeatureSet/AdminDashboard/public /usr/src/app/FeatureSet/AdminDashboard/public
COPY --from=enterprise-frontends /usr/src/app/FeatureSet/AdminDashboard/views /usr/src/app/FeatureSet/AdminDashboard/views
COPY ./ee/LICENSE /usr/src/ee/LICENSE
LABEL org.opencontainers.image.licenses="Apache-2.0 AND LicenseRef-OneUptime-Enterprise"
LABEL com.oneuptime.edition="enterprise"
# As in the Node image: with ONEUPTIME_EDITION=enterprise the server refuses
# to start without its Enterprise module, instead of silently running as the
# Community Edition. IS_ENTERPRISE_EDITION is deprecated and agrees with it.
ENV ONEUPTIME_EDITION=enterprise \
    IS_ENTERPRISE_EDITION=true

# ---------------------------------------------------------------------------
# community: the Community Edition image (--target community, and the
# default target). Keep this stage LAST, and never copy ee/ into it.
# ---------------------------------------------------------------------------
FROM runtime AS community
COPY --from=binary /usr/local/bin/oneuptime /usr/local/bin/oneuptime
COPY --from=frontends /usr/src/app/FeatureSet/Dashboard/public /usr/src/app/FeatureSet/Dashboard/public
COPY --from=frontends /usr/src/app/FeatureSet/Dashboard/views /usr/src/app/FeatureSet/Dashboard/views
COPY --from=frontends /usr/src/app/FeatureSet/AdminDashboard/public /usr/src/app/FeatureSet/AdminDashboard/public
COPY --from=frontends /usr/src/app/FeatureSet/AdminDashboard/views /usr/src/app/FeatureSet/AdminDashboard/views
LABEL com.oneuptime.edition="community"
# ONEUPTIME_EDITION is deliberately NOT set: it stays "auto", which finds no
# Enterprise module in this server, and an operator can still set it to
# "community". IS_ENTERPRISE_EDITION=true would make the server refuse to start.
ENV IS_ENTERPRISE_EDITION=false
