# syntax=docker/dockerfile:1.7
#
# OneUptime-App Dockerfile
#
# The production branch (after the `else` below) builds BOTH editions of the
# App image from this one file:
#
#   --target community    the Community Edition. Apache-2.0 code only: ee/ is
#                         never copied in. It is the LAST stage, so it is also
#                         what a plain `docker build` without --target produces.
#   --target enterprise   the Enterprise Edition: the Community build plus the
#                         ee/ directory (licensed under ee/LICENSE), with the
#                         Dashboard and Admin Dashboard bundles rebuilt to
#                         include the Enterprise UI.
#
# Stage graph:
#
#   base -> community-build -> enterprise-build -> enterprise-pruned
#                           \-> community-pruned
#   runtime -> enterprise   (copies /usr/src out of enterprise-pruned)
#           \-> community   (copies /usr/src out of community-pruned)
#
# BuildKit builds only the stages the chosen target needs, so the community
# target never evaluates `COPY ./ee` and builds from a context without ee/, and
# the enterprise target reuses every cached community-build layer.
# Scripts/GHA/build_docker_images.sh publishes both targets, and the Build
# workflow (.github/workflows/build.yml) builds both on every pull request and
# checks what each image contains.
#
# The images that ship start from `runtime` (Node.js, npm, bash and curl) and
# copy /usr/src out of a pruned build: everything the build needed and the App
# does not run stays behind. That was most of the image: the six frontends'
# own installs (500 MB, there only to bundle them), Common's packages that no
# server code reaches (the Dashboard's diagrams and charts, React, Playwright,
# esbuild, ...), Common's and the App's tests and the type-check's output (the
# App runs the JavaScript the build compiles beside each TypeScript file, not
# tsc's), TypeScript and ts-node (no process of the image loads them), and the
# build toolchain, which stayed in the layers that installed it after `apk
# del`. The pruned stages walk the App's imports
# (Scripts/Docker/PruneUnreachablePackages.js) from its entry, from the
# external calendar's worker thread (which alone requires ical.js), from
# Data Security's names-and-addresses model's worker thread (which alone
# requires ONNX Runtime's WebAssembly build), from the OpenAPI spec's
# worker thread (which builds what GET /api/openapi/spec serves off the
# event loop, #12168), from the
# stack-trace support every start command requires first
# (Common/Server/Utils/TsNode/PrecompiledSourceMaps.js) and, for the
# Enterprise Edition, from ee/'s entry, which the Enterprise loader requires,
# from Migrate.ts, which the Helm chart's migrate job runs (npm run
# migrate), from RotateEncryptionSecret.ts, which npm run
# rotate-encryption-secret and the chart's rotation Job run (#12875), and
# from AdoptEncryptionSecret.ts, which npm run adopt-encryption-secret runs
# (#13026).
# Tests/Ops/ContainerImageHardening.test.js holds the stages to this.

# Pull base image nodejs image.
# Floating on the 26.x patch + alpine3.24 so each rebuild picks up the latest
# Node and Alpine security patches without manual bumps. Lockfiles still keep
# JS deps reproducible.
FROM public.ecr.aws/docker/library/node:26-alpine3.24 AS base
RUN mkdir /tmp/npm &&  chmod 2777 /tmp/npm && chown 1000:1000 /tmp/npm && npm config set cache /tmp/npm --global

RUN npm config set fetch-retries 5
RUN npm config set fetch-retry-mintimeout 20000
RUN npm config set fetch-retry-maxtimeout 60000
# Serialize npm lifecycle scripts so esbuild's postinstall doesn't race against
# concurrent package extractions on BuildKit's overlayfs (ETXTBSY on
# /Common/node_modules/esbuild/bin/esbuild). See esbuild#1711, #2785.
RUN npm config set foreground-scripts true
# ee/package.json depends on Common and App as file: packages. They must stay
# symlinks to /usr/src/Common and /usr/src/app, or ee gets its own copy of
# Common and a second EnterpriseEdition that core never reads. That is npm's
# default today, but the npm update below is unpinned and npm 9.0 briefly made
# copying the default, so pin it.
RUN npm config set install-links false --global

# Update npm to npm@latest with every dependency it bundles (tar, undici,
# brace-expansion, ip-address, ...) reinstalled at the newest version npm's own
# ranges accept. `npm install -g npm@latest` alone ships the dependencies npm
# was packed with, and scanners flagged them in every image. See
# Scripts/Docker/UpdateNpmCli.js.
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js



# Per-build args (GIT_SHA / APP_VERSION) are declared further down so the
# expensive npm ci / build layers stay cacheable across commits and are shared
# by the community and enterprise targets.
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1

LABEL org.opencontainers.image.title="OneUptime App"
LABEL org.opencontainers.image.description="OneUptime core application server — dashboard API, workers, and telemetry ingestion."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"




# Upgrade OS packages, then install runtime tools + build toolchain.
# `apk upgrade` pulls in Alpine security fixes published since the base image
# was built. Build toolchain (.gyp virtual) is installed temporarily for
# native npm modules and is removed after all npm installs complete (see
# `apk del .gyp` below). --no-cache avoids retaining apk index data in the
# image layer.
RUN apk upgrade --no-cache \
    && apk add --no-cache bash curl \
    && apk add --no-cache --virtual .gyp python3 make g++

#Use bash shell by default
SHELL ["/bin/bash", "-c"]


RUN mkdir /usr/src

WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
# Data Security's names-and-addresses model, which the workers run inside the
# scanner (Common/Server/Utils/DataSecurity/Model): its files, fetched from
# the revision NameAddressModel.json pins and checked against their SHA-256
# (any other bytes stop the build), into /usr/src/DataSecurityModel, which
# /usr/src carries into the image; and of ONNX Runtime's WebAssembly package
# only what the model's thread loads in Node.js, not the builds for browsers
# and GPUs it also ships. Before Common's sources, so a change to them does
# not fetch the model again. Scripts/Docker/FetchDataSecurityModel.js.
COPY ./packages/Common/Server/Utils/DataSecurity/Model/NameAddressModel.json /tmp/NameAddressModel.json
COPY ./Scripts/Docker/FetchDataSecurityModel.js /tmp/FetchDataSecurityModel.js
RUN node /tmp/FetchDataSecurityModel.js --manifest /tmp/NameAddressModel.json --runtime /usr/src/Common/node_modules/onnxruntime-web \
    && rm /tmp/FetchDataSecurityModel.js /tmp/NameAddressModel.json
COPY ./packages/Common /usr/src/Common
# mermaid for the docs, built from mermaid's ES module source with the
# packages npm just installed (Common/Scripts/build-mermaid-browser.js) and
# served at /oneuptime-assets/mermaid. A build that fails stops the image here
# rather than leaving a page without its diagrams. It runs after the COPY
# above so that it replaces any Common/build/mermaid-browser the build
# context brought along (a build made on a developer's machine).
RUN node /usr/src/Common/Scripts/build-mermaid-browser.js
# The shared vendor assets, the brand images and mermaid's build, each script,
# stylesheet and drawing with the brotli and the gzip the App sends in its
# place, as it sends the frontends' (Common/UI/esbuild-precompress.js, #12519).
# --write fails where a folder is not there or holds nothing to compress.
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    /usr/src/Common/Server/Static/Vendor \
    /usr/src/Common/Server/Static/Brand \
    /usr/src/Common/build/mermaid-browser

ENV PRODUCTION=true

WORKDIR /usr/src/app

# Install app dependencies.
# aedes (the MQTT broker) publishes its examples/ directory, and
# examples/clusters/package.json is named "aedes_clusters": the name of a
# malware package on npm (GHSA-8m4c-fp49-4pw5). Image scanners identify
# packages by package.json name, so every App image reported a critical
# "malware" finding for an example nothing loads. Delete it in the same layer
# as the install, so no layer of the image carries it.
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

# The session-replay browser recorder. Its own tiny dependency set (rrweb,
# pinned exactly) rather than Common's, because this bundle is served to
# third-party origins and must not carry any server dependency.
WORKDIR /usr/src/app/FeatureSet/BrowserRecorder
COPY ./packages/App/FeatureSet/BrowserRecorder/package*.json /usr/src/app/FeatureSet/BrowserRecorder/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

# Remove the build toolchain (python3/make/g++) now that all native npm modules
# have been compiled. This keeps build-time CVEs out of the runtime image.
RUN apk del .gyp

WORKDIR /usr/src/app

# Expose ports.
#   - 3002: OneUptime-backend
EXPOSE 3002

{{ if eq .Env.ENVIRONMENT "development" }}
# ee/ is never copied into the development image, so it builds without ee/.
# Scripts/Dev/docker-compose.dev.yml bind-mounts ee/ at /usr/src/ee instead,
# and scripts/dev.sh installs ee's own dependencies when it is there.
#
# ee/package.json links Common and App as file:../packages/{Common,App} (the
# repository layout). These links recreate that layout in the container, so
# ee's node_modules/{Common,App} resolve to /usr/src/Common and /usr/src/app:
# the files the App runs, one module instance each.
RUN mkdir -p /usr/src/packages \
    && ln -s ../Common /usr/src/packages/Common \
    && ln -s ../app /usr/src/packages/App
#Run the app
CMD [ "npm", "run", "dev" ]
{{ else }}
# ---------------------------------------------------------------------------
# community-build: the complete Community Edition build. Every heavy layer is
# in this stage, so both targets share it.
# ---------------------------------------------------------------------------
FROM base AS community-build
# Per-build version args. Declared here (not at the top) so the npm ci layers
# above stay cacheable across commits. GIT_SHA/APP_VERSION must be set BEFORE
# build-frontends:prod because the service worker bakes the version in at build
# time (see Common/Scripts/generate-service-worker.js).
ARG GIT_SHA
ARG APP_VERSION
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"
# Copy app source, the frontends' with it. --chown sets node (UID 1000)
# ownership at copy time so we avoid a slow recursive `chown -R` over
# node_modules; deps stay root-owned and world-readable, which the node user
# can still read.
COPY --chown=1000:1000 ./packages/App /usr/src/app
# Bundle frontend source. There is no ee/ in this stage, so the Dashboard and
# Admin Dashboard bundle their Community stubs (Common/UI/esbuild-enterprise.js).
RUN npm run build-frontends:prod
# Each production build writes, beside every script and stylesheet, the brotli
# and the gzip the App sends in its place, so the ingress does not compress the
# same bytes for every visitor (Common/UI/esbuild-precompress.js, #12392).
# Refuse an image whose build left one out. The browser recorder has a build
# of its own.
RUN node /usr/src/Common/UI/esbuild-precompress.js --check \
    FeatureSet/Accounts/public/dist \
    FeatureSet/Dashboard/public/dist \
    FeatureSet/AdminDashboard/public/dist \
    FeatureSet/StatusPage/public/dist \
    FeatureSet/PublicDashboard/public/dist
# The session recorder's scripts, which customers' sites load: its build is
# its own and writes no encodings, so they are compressed here, once (#12519).
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    FeatureSet/BrowserRecorder/public/dist
# The docs' and the API reference's Tailwind stylesheets, so their pages link
# one file instead of generating their CSS in the browser (Utils/DocsTailwind.ts).
# Written into FeatureSet/Docs/build and FeatureSet/APIReference/build, which
# the pruned stages keep (they remove /usr/src/app/build, the type-check's).
RUN npm run build-docs-css
# The docs' own files and the two stylesheets just built, compressed once as
# the vendor assets are, rather than by the ingress for every first visit
# (#12519).
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    FeatureSet/Docs/Static \
    FeatureSet/Docs/build/tailwind \
    FeatureSet/APIReference/build/tailwind
# Type-check app server source (not packages/App/Tests, which the pruned stages
# delete and the Compile workflow type-checks separately via `npm run compile`).
# The JavaScript the image runs is compiled in the pruned stages below, after
# every bundle is built.
RUN npm run compile-server
# The license terms travel with both images: LICENSE (the Apache License 2.0,
# after a preamble that carves ee/ out of it) and the NOTICE that repeats that
# split (the enterprise target adds ee/LICENSE with ee/). Root-owned, so the
# node user can read them but not change them. Copied after the Community
# build, so editing either file does not redo it.
COPY ./LICENSE ./NOTICE /usr/src/
# The agents' install scripts and the files they download, which the App
# serves at /install/<agent> (FeatureSet/Install; Common/Types/InstallScripts
# lists every file), so every OneUptime hands out the agents of its own
# release and no install command names GitHub. Each folder keeps the
# repository's path under /usr/src. Root-owned like the licence files: the
# node user reads them and cannot change what is piped into a root shell.
# After the build, so editing an agent does not redo it.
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
# .dockerignore leaves HelmChart/ out of the context except these three files.
COPY ./HelmChart/Public/kubernetes-agent/troubleshoot.sh /usr/src/HelmChart/Public/kubernetes-agent/troubleshoot.sh
# The air-gapped image bundle script, served at /install/air-gapped.
COPY ./HelmChart/AirGap/install.sh /usr/src/HelmChart/AirGap/install.sh
# The diagnostic script of a Helm install, served at /install/diagnose.
COPY ./HelmChart/Public/diagnose.sh /usr/src/HelmChart/Public/diagnose.sh
# The CLI, Probe, and Runner installers, served at /install/cli, /install/probe,
# and /install/runner.
COPY ./packages/CLI/Install /usr/src/packages/CLI/Install
COPY ./packages/Probe/Install /usr/src/packages/Probe/Install
COPY ./packages/Runner/Install /usr/src/packages/Runner/Install
# The quickstart's doctor, which compose.quickstart.yml's doctor service runs
# with this image's node (#12818), and the modules it shares with npm run
# doctor, the renderer of OneUptime's answer among them (ServerFindings.js,
# #12819): plain CommonJS that needs nothing else. Each keeps its repository
# path under /usr/src, root-owned; .dockerignore lets exactly these through,
# and Tests/Ops/QuickstartDoctor.test.js fails while one it requires is not here.
COPY ./Scripts/Install/QuickstartDoctor.js /usr/src/Scripts/Install/QuickstartDoctor.js
COPY ./Scripts/Install/DoctorFinding.js /usr/src/Scripts/Install/DoctorFinding.js
COPY ./Scripts/Install/DoctorOutput.js /usr/src/Scripts/Install/DoctorOutput.js
COPY ./Scripts/Install/DoctorReport.js /usr/src/Scripts/Install/DoctorReport.js
COPY ./Scripts/Install/ServerFindings.js /usr/src/Scripts/Install/ServerFindings.js
COPY ./Scripts/Install/StartOutput.js /usr/src/Scripts/Install/StartOutput.js
COPY ./Scripts/Install/UncheckedChecks.js /usr/src/Scripts/Install/UncheckedChecks.js

# ---------------------------------------------------------------------------
# enterprise-build: community-build plus ee/.
# ---------------------------------------------------------------------------
FROM community-build AS enterprise-build
# ee/package.json links Common and App as file:../packages/{Common,App} (the
# repository layout). Recreate that layout, so ee's node_modules/{Common,App}
# resolve to /usr/src/Common and /usr/src/app: the files the App runs, one
# module instance each.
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
# Type-check the ee server, as `npm run compile` does for core: the image runs
# the JavaScript compiled below without checking it, so this is the only type
# check ee gets in the image. The ee UI is type-checked in CI (compile-ee), just
# as the image never type-checks the frontends either. Give tsc the same 8 GiB
# heap that ee/package.json and packages/App/package.json use: ee/Server
# reaches Common/Server and outgrows Node's default 4 GiB heap.
RUN NODE_OPTIONS="--max-old-space-size=8192${NODE_OPTIONS:+ $NODE_OPTIONS}" ./node_modules/.bin/tsc -p tsconfig.json
WORKDIR /usr/src/app
# Rebuild ONLY the two frontends that have an Enterprise UI.
# ONEUPTIME_EDITION=enterprise turns a missing ee plugin into a build error
# instead of a quiet Community bundle, and puts the edition into the service
# worker's cache version, so browsers drop Community assets after a switch.
RUN ONEUPTIME_EDITION=enterprise bash scripts/frontend-run.sh FeatureSet/Dashboard build \
    && ONEUPTIME_EDITION=enterprise bash scripts/frontend-run.sh FeatureSet/AdminDashboard build
# esbuild also honours the frontends' tsconfig paths, which point the plugin
# specifiers at the Community stubs, so a broken alias would fall back to the
# Community UI without any error. Each ee plugin exports a sentinel string:
# refuse to produce an Enterprise image whose bundles do not contain it.
RUN grep -rqF ONEUPTIME_EE_DASHBOARD_PLUGIN_v1 FeatureSet/Dashboard/public/dist \
    || { echo "The Dashboard bundle does not contain the Enterprise UI: ONEUPTIME_EE_DASHBOARD_PLUGIN_v1 is not in FeatureSet/Dashboard/public/dist." >&2; exit 1; }
RUN grep -rqF ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1 FeatureSet/AdminDashboard/public/dist \
    || { echo "The Admin Dashboard bundle does not contain the Enterprise UI: ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1 is not in FeatureSet/AdminDashboard/public/dist." >&2; exit 1; }
# The two rebuilt bundles, compressed as the Community build's are.
RUN node /usr/src/Common/UI/esbuild-precompress.js --check \
    FeatureSet/Dashboard/public/dist \
    FeatureSet/AdminDashboard/public/dist
# ee's devDependencies (typescript, jest, ts-jest, @types) were only needed for
# the type-check above. The Common and App links are dependencies and stay.
RUN npm --prefix /usr/src/ee prune --omit=dev --ignore-scripts

# ---------------------------------------------------------------------------
# runtime: what both editions' images start from. Node.js, the updated npm,
# bash and curl - no build toolchain and no npm install: each edition copies
# /usr/src out of its pruned build stage below.
# ---------------------------------------------------------------------------
FROM public.ecr.aws/docker/library/node:26-alpine3.24 AS runtime
RUN mkdir /tmp/npm &&  chmod 2777 /tmp/npm && chown 1000:1000 /tmp/npm && npm config set cache /tmp/npm --global

# Update npm to npm@latest with every dependency it bundles, as the base stage
# does: this is the npm the images ship (Scripts/Docker/UpdateNpmCli.js).
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

LABEL org.opencontainers.image.title="OneUptime App"
LABEL org.opencontainers.image.description="OneUptime core application server — dashboard API, workers, and telemetry ingestion."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"

# Alpine security fixes published since the base image was built, and the
# runtime tools the base stage installs.
RUN apk upgrade --no-cache \
    && apk add --no-cache bash curl

SHELL ["/bin/bash", "-c"]

ENV PRODUCTION=true

WORKDIR /usr/src/app

# Expose ports.
#   - 3002: OneUptime-backend
EXPOSE 3002

# ---------------------------------------------------------------------------
# enterprise-pruned: enterprise-build with only what the Enterprise Edition
# runs. Common is pruned to the packages the App, its worker threads (the
# external calendar's, the names-and-addresses model's, the compatible
# endpoints' translation threads), the stack-trace support and ee/ reach;
# the App loses its development packages (ts-node and TypeScript with them:
# the image runs the JavaScript compiled above, and the check after the
# prune holds it to that), the frontends their installs (their bundles are
# built), and Common and the App their tests and the type-check's output.
#
# Each frontend keeps only what the App serves of it once it is built: its
# bundle and static files (public/) and its page (views/index.ejs), the
# paths FeatureSet/Frontend/Index.ts reads. Its sources, translations and
# build configuration went into the bundle, and nothing reads them again:
# 292 MiB of the image, the Dashboard's src/ with its locales nearly all of
# it (#12137). The browser recorder keeps its bundle and the Manifest the
# App reads it through; the React Native recorder, which the App never
# serves, goes whole.
# ---------------------------------------------------------------------------
FROM enterprise-build AS enterprise-pruned
# Compile the App's TypeScript, Common's and ee/'s to JavaScript, each file
# beside its TypeScript, as ts-node compiled them when the image ran it (the
# same TypeScript, the App's tsconfig and options, the same decorator
# metadata; source maps for stack traces): the image runs JavaScript, and none
# of its processes loads TypeScript or ts-node
# (Common/Server/Utils/TsNode/Precompile.js). Here, after every bundle the
# build made, so each bundle is built from the TypeScript alone: esbuild takes
# Foo.js over Foo.ts for a file it reaches through node_modules, and the
# frontends reach Common through node_modules/Common, so a bundle built after
# this took Common's compiled CommonJS - past the browser stand-ins Common's
# package.json names by their .ts - and with it the server's packages
# (TypeORM's Node build), and failed.
RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common --root /usr/src/ee
# Build the whole OpenAPI spec that GET /api/openapi/spec serves, once, here,
# from the JavaScript just compiled. It goes to Common/build/openapi-spec,
# with a placeholder where each deployment puts its own server URL (#12497,
# Common/Server/Utils/OpenAPISpecPrebuilt.ts). Without it, every API pod
# built the spec at every start: 7 to 10 s of a core, in a thread.
RUN node /usr/src/Common/Server/Utils/OpenAPISpecPrebuild.js
# Write the names of the schema migrations, in the order they run, from the
# JavaScript just compiled, to Common/build/schema-migrations (#12145,
# Common/Server/Infrastructure/Postgres/SchemaMigrationList.ts). A process that
# never applies them - every one but the migrate job's, where the Helm chart
# runs one - waits on these names instead of loading over 1,300 migrations.
RUN node /usr/src/Common/Server/Infrastructure/Postgres/SchemaMigrationNamesPrebuild.js
COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js
RUN node /tmp/PruneUnreachablePackages.js \
        --entry /usr/src/app/Index.ts \
        --entry /usr/src/app/Migrate.ts \
        --entry /usr/src/app/RotateEncryptionSecret.ts \
        --entry /usr/src/app/AdoptEncryptionSecret.ts \
        --entry /usr/src/Common/Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansionWorker.cjs \
        --entry /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelWorker.cjs \
        --entry /usr/src/app/FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationWorker.cjs \
        --entry /usr/src/app/FeatureSet/Telemetry/Utils/Dsym/DsymUploadWorker.cjs \
        --entry /usr/src/Common/Server/Utils/OpenAPISpecWorker.cjs \
        --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js \
        --entry /usr/src/ee/Server/Index.ts \
        --entry-loader /usr/src/app/Utils/EnterpriseLoader.ts \
        --entry-loader /usr/src/Common/Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansion.ts \
        --entry-loader /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelThread.ts \
        --entry-loader /usr/src/app/FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationPool.ts \
        --entry-loader /usr/src/app/FeatureSet/Telemetry/Utils/Dsym/DsymUploadThread.ts \
        --entry-loader /usr/src/Common/Server/Utils/OpenAPISpecThread.ts \
        --package /usr/src/Common \
    && npm prune --omit=dev --offline --no-audit --no-fund \
    && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" \
    && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/Common/Tests /usr/src/app/build /usr/src/app/Tests /usr/src/app/FeatureSet/BrowserRecorder/Tests /usr/src/app/FeatureSet/MCP/Tests /usr/src/app/FeatureSet/MobileRecorder /usr/src/app/FeatureSet/*/node_modules \
    && for frontend in Accounts Dashboard AdminDashboard StatusPage PublicDashboard; do find /usr/src/app/FeatureSet/$frontend -mindepth 1 -maxdepth 1 ! -name public ! -name views -exec rm -rf {} +; done \
    && find /usr/src/app/FeatureSet/BrowserRecorder -mindepth 1 -maxdepth 1 ! -name public ! -name 'Manifest.*' -exec rm -rf {} +

# ---------------------------------------------------------------------------
# enterprise: the Enterprise Edition image (--target enterprise).
# ---------------------------------------------------------------------------
FROM runtime AS enterprise
# pg_dump and pg_restore for Admin Dashboard > Settings > Backups
# (ee/Server/Backup/Postgres/PostgresTools.ts finds them in
# /usr/libexec/postgresql<N>). pg_dump must be at least as new as the server it
# dumps, so one set per PostgreSQL major a server may run. Enterprise only: the
# Community Edition has no backups, and this stage is the only one that installs
# them.
RUN apk add --no-cache postgresql16-client postgresql17-client postgresql18-client
COPY --from=enterprise-pruned /usr/src /usr/src
ARG GIT_SHA
ARG APP_VERSION
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"
LABEL org.opencontainers.image.licenses="Apache-2.0 AND LicenseRef-OneUptime-Enterprise"
LABEL com.oneuptime.edition="enterprise"
# The Enterprise loader's image marker (packages/App/Utils/EnterpriseLoader.ts):
# with ONEUPTIME_EDITION=enterprise ee/ MUST load, and the App refuses to boot
# when it cannot, instead of silently running as the Community Edition.
ENV ONEUPTIME_EDITION=enterprise
# Deprecated: the image, not this variable, picks the edition. It stays true
# here to agree with the image; the boot guard only acts on true without ee/.
# What the App actually loaded is the edition, and that is what env.js reports.
ENV IS_ENTERPRISE_EDITION=true
USER node
# Run the app: package.json's start script, through sh instead of npm.
# `npm start` stays running as node's parent, a second Node.js process in the
# container. The Kubernetes agent's eBPF instrumentation (OBI) installs its
# Node.js agent through the inspector that SIGUSR1 opens on 127.0.0.1:9229, a
# port every process in the pod shares, so with npm there the agent can land in
# npm twice and never in the app. Then none of the app's Postgres, Redis or
# outgoing HTTP calls join the trace of the request that made them, and which
# way it goes is decided again at every pod start. sh execs node, so node is
# this container's only process (PID 1) and gets SIGTERM itself, which
# GracefulShutdown handles. Tests/Ops/NodeImageStartCommand.test.js keeps this
# CMD the same as the start script.
#
# The script first sizes node's heap to the container's memory limit: three
# quarters of it (cgroup v2's memory.max, of the process's own cgroup or the
# one at /sys/fs/cgroup, or cgroup v1's memory.limit_in_bytes), at least 256 MB
# and at most 8096 MB, and 8096 MB when the container has no limit. A fixed
# 8096 MB let V8 grow the heap past a smaller limit, where the kernel killed
# the container instead of V8 collecting harder; the quarter left is for what
# node holds beside the heap. An operator's own --max-old-space-size in
# NODE_OPTIONS comes after this one and wins. Every image's start script opens
# with the same rule (Tests/Ops/NodeImageHeapLimit.test.js).
#
# Then node runs Index.js, the JavaScript the build compiled from Index.ts,
# after Common's PrecompiledSourceMaps.js: it gives stack traces the TypeScript
# files, lines and columns from the maps the build wrote, and refuses to load
# any TypeScript (Tests/Ops/ImagesRunJavaScript.test.js).
CMD [ "sh", "-c", "heap=8096; found=0; for file in \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)/memory.max\" /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do limit=$(cat \"$file\" 2>/dev/null); case $limit in ''|*[!0-9]*|????????????????*) ;; *) found=1; heap=$((limit / 1048576 * 3 / 4)); [ $heap -ge 256 ] || heap=256; case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) [ $heap -le 8096 ] || heap=8096 ;; *) max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap ;; esac; break ;; esac; done; if [ $found -eq 0 ]; then case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) ;; *) heap=$NODE_MAX_HEAP_MB; [ $heap -ge 256 ] || heap=256 ;; esac; fi; export NODE_OPTIONS=\"--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --no-node-snapshot --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js" ]

# ---------------------------------------------------------------------------
# community-pruned: community-build with only what the Community Edition runs,
# pruned as enterprise-pruned is, from the App's entry and the external
# calendar's worker.
# ---------------------------------------------------------------------------
FROM community-build AS community-pruned
# The App's TypeScript and Common's, compiled as the Enterprise Edition's are
# (see enterprise-pruned).
RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common
# The whole OpenAPI spec, built from this edition's JavaScript, as
# enterprise-pruned builds it.
RUN node /usr/src/Common/Server/Utils/OpenAPISpecPrebuild.js
# The schema migrations' names, written as enterprise-pruned writes them.
RUN node /usr/src/Common/Server/Infrastructure/Postgres/SchemaMigrationNamesPrebuild.js
COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js
RUN node /tmp/PruneUnreachablePackages.js \
        --entry /usr/src/app/Index.ts \
        --entry /usr/src/app/Migrate.ts \
        --entry /usr/src/app/RotateEncryptionSecret.ts \
        --entry /usr/src/app/AdoptEncryptionSecret.ts \
        --entry /usr/src/Common/Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansionWorker.cjs \
        --entry /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelWorker.cjs \
        --entry /usr/src/app/FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationWorker.cjs \
        --entry /usr/src/app/FeatureSet/Telemetry/Utils/Dsym/DsymUploadWorker.cjs \
        --entry /usr/src/Common/Server/Utils/OpenAPISpecWorker.cjs \
        --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js \
        --entry-loader /usr/src/app/Utils/EnterpriseLoader.ts \
        --entry-loader /usr/src/Common/Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansion.ts \
        --entry-loader /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelThread.ts \
        --entry-loader /usr/src/app/FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationPool.ts \
        --entry-loader /usr/src/app/FeatureSet/Telemetry/Utils/Dsym/DsymUploadThread.ts \
        --entry-loader /usr/src/Common/Server/Utils/OpenAPISpecThread.ts \
        --package /usr/src/Common \
    && npm prune --omit=dev --offline --no-audit --no-fund \
    && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" \
    && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/Common/Tests /usr/src/app/build /usr/src/app/Tests /usr/src/app/FeatureSet/BrowserRecorder/Tests /usr/src/app/FeatureSet/MCP/Tests /usr/src/app/FeatureSet/MobileRecorder /usr/src/app/FeatureSet/*/node_modules \
    && for frontend in Accounts Dashboard AdminDashboard StatusPage PublicDashboard; do find /usr/src/app/FeatureSet/$frontend -mindepth 1 -maxdepth 1 ! -name public ! -name views -exec rm -rf {} +; done \
    && find /usr/src/app/FeatureSet/BrowserRecorder -mindepth 1 -maxdepth 1 ! -name public ! -name 'Manifest.*' -exec rm -rf {} +

# ---------------------------------------------------------------------------
# community: the Community Edition image (--target community, and the default
# target). Keep this stage LAST, and never copy ee/ into it.
# ---------------------------------------------------------------------------
FROM runtime AS community
COPY --from=community-pruned /usr/src /usr/src
# The Community bundles must not contain the Enterprise UI.
RUN if grep -rlF -e ONEUPTIME_EE_DASHBOARD_PLUGIN_v1 -e ONEUPTIME_EE_ADMIN_DASHBOARD_PLUGIN_v1 FeatureSet/Dashboard/public/dist FeatureSet/AdminDashboard/public/dist; then \
        echo "The Community Edition bundles listed above contain the Enterprise UI." >&2; \
        exit 1; \
    fi
ARG GIT_SHA
ARG APP_VERSION
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"
LABEL org.opencontainers.image.licenses="Apache-2.0"
LABEL com.oneuptime.edition="community"
# ONEUPTIME_EDITION is deliberately NOT set here. It stays "auto", which finds
# no ee/ in this image, and an operator can still set it to "community".
# Deprecated. false here: true on this image makes the App refuse to start
# (packages/App/Utils/EnterpriseLoader.ts enforceBootGuards).
ENV IS_ENTERPRISE_EDITION=false
USER node
# Run the app through sh, not npm, so node is the container's only process,
# with a heap sized to the container's memory limit, and run the JavaScript the
# build compiled; see the enterprise stage above.
CMD [ "sh", "-c", "heap=8096; found=0; for file in \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)/memory.max\" /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do limit=$(cat \"$file\" 2>/dev/null); case $limit in ''|*[!0-9]*|????????????????*) ;; *) found=1; heap=$((limit / 1048576 * 3 / 4)); [ $heap -ge 256 ] || heap=256; case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) [ $heap -le 8096 ] || heap=8096 ;; *) max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap ;; esac; break ;; esac; done; if [ $found -eq 0 ]; then case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) ;; *) heap=$NODE_MAX_HEAP_MB; [ $heap -ge 256 ] || heap=256 ;; esac; fi; export NODE_OPTIONS=\"--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --no-node-snapshot --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js" ]
{{ end }}
