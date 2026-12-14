# syntax=docker/dockerfile:1.19
#
# OneUptime Browser Runner Dockerfile (oneuptime/browser-runner)
#
# Where the probe's synthetic monitors run their Playwright scripts: the
# probe (oneuptime/probe) is the Rust probe, which has no browsers, and sends
# each check to this image beside it (#14006). Each check runs as the Node.js
# probe ran it, from the same code (packages/Probe/BrowserRunner and
# packages/Probe/Utils/Monitors/SyntheticRuntime): a worker process of its
# own, under a user of its own while the runner runs as root, whose browser
# reaches the network only through the check's egress proxy, and whose script
# runs inside the browser.
#
# Stage graph:
#
#   base   Node.js, tini and the browsers' system libraries
#     -> build  installs, type-checks, compiles and prunes the probe's code
#               and Common to what the runner runs, and compiles the
#               synthetic runtime's native helpers
#     \-> (last) copies /usr/src and the helpers out of build, and installs
#                the browsers with the runner's own Playwright, so they are
#                always the ones it drives
#
# It is the Node.js probe's image (packages/Probe/Dockerfile.tpl before the
# probe image became the Rust probe) without what only the probe's other
# monitors needed: the SQL Server driver, the Kerberos client, ping, dig,
# traceroute and tcpdump. Tests/Ops/ContainerImageHardening.test.js holds the
# stages to this.
#
# Syntax 1.19 is the first whose stable channel has COPY --exclude, which keeps
# Common's and the probe's tests out of the image.

FROM public.ecr.aws/docker/library/node:26-bookworm-slim AS base
RUN mkdir /tmp/npm &&  chmod 2777 /tmp/npm && chown 1000:1000 /tmp/npm && npm config set cache /tmp/npm --global

RUN npm config set fetch-retries 5
RUN npm config set fetch-retry-mintimeout 20000
RUN npm config set fetch-retry-maxtimeout 60000

# npm@latest with every dependency it bundles reinstalled at the newest
# version npm's own ranges accept (Scripts/Docker/UpdateNpmCli.js).
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

ENV NODE_OPTIONS="--use-openssl-ca"

LABEL org.opencontainers.image.title="OneUptime Browser Runner"
LABEL org.opencontainers.image.description="Runs OneUptime synthetic monitors' Playwright scripts in Chromium and Firefox for the probe beside it."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs/probe/custom-probe"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

## Add Intermediate Certs
COPY ./packages/Common/SslCertificates /usr/local/share/ca-certificates
{{- if file.Exists "SslCertificates" }}
COPY ./SslCertificates /usr/local/share/ca-certificates
{{- end }}

# What the running runner needs, in one layer: tini, to reap the browsers'
# processes; ca-certificates, for update-ca-certificates and the
# certificates copied above; and the browsers' system libraries. The build
# toolchain is not here: the build stage installs it, and the image that
# ships never has it.
RUN apt-get update \
    && apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        tini ca-certificates \
        libnss3 libnspr4 libatk1.0-0 libatk-bridge2.0-0 libcups2 libdrm2 \
        libxkbcommon0 libxcomposite1 libxdamage1 libxfixes3 libxrandr2 \
        libgbm1 libgtk-3-0 libpango-1.0-0 libcairo2 libgdk-pixbuf2.0-0 \
        libasound2 libatspi2.0-0 \
    && update-ca-certificates \
    && rm -rf /var/lib/apt/lists/*

SHELL ["/bin/bash", "-c"]

RUN mkdir -p /usr/src

ENV PRODUCTION=true

# Playwright's browsers are installed to a fixed path any user can read.
ENV PLAYWRIGHT_BROWSERS_PATH=/ms-playwright-browsers

ENTRYPOINT ["/usr/bin/tini", "--"]

# ---------------------------------------------------------------------------
# build: installs Common's packages and the probe's, type-checks, compiles
# and prunes them, and compiles the synthetic runtime's native helpers. None
# of this stage's layers ship.
# ---------------------------------------------------------------------------
FROM base AS build

# The build toolchain, for node-gyp and the native npm modules the packages
# install, and gcc for the native helpers below. It stays in this stage.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        python3 make g++ unixodbc-dev \
    && rm -rf /var/lib/apt/lists/*

ARG APP_VERSION

WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
RUN sed -i "s/\"version\": \".*\"/\"version\": \"$APP_VERSION\"/g" /usr/src/Common/package.json
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
# Common without its tests, which no image runs (packages/Probe/Dockerfile.tpl
# says why they are left out as they are copied).
COPY --exclude=Tests ./packages/Common /usr/src/Common

WORKDIR /usr/src/app
COPY ./packages/Probe/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

# The synthetic runtime's native helpers, as the Node.js probe's image built
# them, at the paths the runtime loads them from: Firefox's no-sync preload
# (SyntheticBrowser, FIREFOX_NO_SYNC_LIBRARY_PATH) and the process-memory
# helper (ProcessTreeMemory, PROCESS_MEMORY_HELPER_PATH). Root-owned, the
# helper 0700: the checks' users can neither replace nor run it.
COPY ./packages/Probe/Utils/Monitors/SyntheticRuntime/Native/synthetic-no-sync.c /tmp/synthetic-no-sync.c
RUN mkdir -p /usr/lib/oneuptime-probe \
    && gcc -shared -fPIC -O2 -Wall -Wextra -Werror \
        -o /usr/lib/oneuptime-probe/libsynthetic-no-sync.so /tmp/synthetic-no-sync.c \
    && rm /tmp/synthetic-no-sync.c \
    && chown -R root:root /usr/lib/oneuptime-probe \
    && chmod 0755 /usr/lib/oneuptime-probe \
    && chmod 0644 /usr/lib/oneuptime-probe/libsynthetic-no-sync.so
COPY ./packages/Probe/Utils/Monitors/SyntheticRuntime/Native/synthetic-process-memory.c /tmp/synthetic-process-memory.c
RUN gcc -O2 -Wall -Wextra -Werror \
        -o /usr/lib/oneuptime-probe/synthetic-process-memory /tmp/synthetic-process-memory.c \
    && rm /tmp/synthetic-process-memory.c \
    && chown root:root /usr/lib/oneuptime-probe/synthetic-process-memory \
    && chmod 0700 /usr/lib/oneuptime-probe/synthetic-process-memory

# The probe's code without its tests, type-checked, then compiled to
# JavaScript beside its TypeScript, as the Node.js probe's image did: the
# runner and its checks' workers run JavaScript, and load no TypeScript.
COPY --exclude=Tests ./packages/Probe /usr/src/app
RUN npm run compile
RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common

# Leave in /usr/src only what the runner runs, as the Node.js probe's image
# did: Common pruned to the packages its code reaches, both folders of code
# pruned to the modules it loads (--source), and the probe's packages without
# their development ones (ts-node and TypeScript go with them: it runs the
# JavaScript compiled above, and the check after the prune holds it to that),
# nor the type-check's output. The walk starts from what the runner runs: its
# entry; the check's worker, which ProcessRunner forks by a path the runner
# computes; and the stack-trace support its start command requires first.
# Then the checks' users, which are not image users, must be able to read and
# traverse every file they execute or import.
COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js
RUN node /tmp/PruneUnreachablePackages.js \
        --entry /usr/src/app/BrowserRunner/Index.ts \
        --entry /usr/src/app/Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorker.ts \
        --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js \
        --entry-loader /usr/src/app/Utils/Monitors/SyntheticRuntime/ProcessRunner.ts \
        --package /usr/src/Common \
        --source /usr/src/Common \
        --source /usr/src/app \
    && npm prune --omit=dev --offline --no-audit --no-fund \
    && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" \
    && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/app/build \
    && chmod -R a+rX /usr/src/Common /usr/src/app

# ---------------------------------------------------------------------------
# The image that ships: the base, the runner and its helpers as the build
# stage left them, and the browsers.
# ---------------------------------------------------------------------------
FROM base

COPY --from=build /usr/src /usr/src
COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe

WORKDIR /usr/src/app

# The browsers, with the runner's own Playwright, so they are the revisions
# it drives. Chromium and Firefox only: Common/Types/BrowserType.ts enables
# no other. FFmpeg (libavcodec59), xvfb and xserver-common go again in the
# same layer, as in the Node.js probe's image: the browsers run headless and
# play WebM and Ogg with their own decoders
# (packages/Probe/Tests/Build/ProbeBrowserInstall.test.ts).
RUN apt-get update \
    && npx playwright install --with-deps chromium firefox \
    && apt-get purge -y --auto-remove libavcodec59 xvfb xserver-common \
    && rm -rf /var/lib/apt/lists/* \
    && chmod -R a+rX /ms-playwright-browsers

# The process-memory helper is loaded once more in the image as it ships,
# which never had the build toolchain: run without arguments, it exits 2.
RUN { /usr/lib/oneuptime-probe/synthetic-process-memory 2>/dev/null; test $? -eq 2; }

# 127.0.0.1: nothing outside its network namespace reaches it. Its key, a new
# one each time it starts, is written for the probe beside it to read: the
# probe sends it with every check, and the runner runs no other.
ENV BIND_HOST=127.0.0.1
ENV PORT=4100
ENV PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key

EXPOSE 4100

HEALTHCHECK --interval=15s --timeout=5s --start-period=15s --retries=3 \
  CMD ["node", "-e", "fetch('http://127.0.0.1:' + (process.env.PORT || 4100) + '/healthz').then((r) => process.exit(r.ok ? 0 : 1)).catch(() => process.exit(1))"]

ARG GIT_SHA
ARG APP_VERSION
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"
# Read by no build step, so the community and enterprise passes share the
# layers above.
ARG IS_ENTERPRISE_EDITION=false
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}

# Root, so the supervisor can give each check's worker a user of its own.
CMD [ "node", "--no-node-snapshot", "--require", "Common/Server/Utils/TsNode/PrecompiledSourceMaps.js", "BrowserRunner/Index.js" ]
