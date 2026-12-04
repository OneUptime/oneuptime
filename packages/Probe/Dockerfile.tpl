# syntax=docker/dockerfile:1.19
#
# OneUptime-Probe Dockerfile
#
# Stage graph (production):
#
#   base   Node.js, the tools the probe's monitors run, the SQL Server ODBC
#          driver and the Kerberos client
#     -> build  installs, type-checks and prunes the probe and Common, and
#               compiles the synthetic monitors' native helpers
#     \-> (last) copies /usr/src and the helpers out of build, and installs the
#                browsers Playwright runs
#
# The probe imports a part of Common, but Common's package.json lists every
# package any part of OneUptime needs, and the image that shipped was the one
# stage that installed them all: Common's packages (the Dashboard's diagrams
# and charts, React, Twilio, ...), the probe's own development packages
# (TypeScript, jest, ts-node, nodemon), the type-check's output, and the build
# toolchain, which stayed in the layer that installed it after it was purged.
# Now the build stage installs, type-checks and prunes Common to the packages
# the probe reaches (Scripts/Docker/PruneUnreachablePackages.js), the probe's
# development packages go, and the image copies /usr/src out of it. At 18.3.0
# the image was 4.78 GB unpacked and a 1,023 MiB download; built this way it
# is 3.31 GB and 774 MiB, of which the browsers are 1.08 GB and 433 MiB
# (#12134). The development image (ENVIRONMENT=development) is the build stage
# with the browsers: everything installed where it runs, the toolchain
# included, as before. Tests/Ops/ContainerImageHardening.test.js holds the
# stages to this, and Tests/Ops/ProbeImageRuntime.test.js runs the image the
# Build workflow builds as Docker Compose runs a probe, monitors and all.
#
# Syntax 1.19 is the first whose stable channel has COPY --exclude, which keeps
# Common's and the Probe's tests out of the image (see the copy of Common below).

# Pull base image nodejs image.
# Floating on the 26.x patch + bookworm-slim so each rebuild picks up the
# latest Node and Debian security patches without manual bumps. Lockfiles
# still keep JS deps reproducible. The slim variant drops the full image's
# preinstalled toolchain (and its hundreds of OS-package CVEs); everything the
# probe needs is installed explicitly below. The Debian release is pinned
# (bookworm) because the apt package list below is release-specific (e.g.
# libgdk-pixbuf2.0-0 has no install candidate on trixie).
FROM public.ecr.aws/docker/library/node:26-bookworm-slim AS base
RUN mkdir /tmp/npm &&  chmod 2777 /tmp/npm && chown 1000:1000 /tmp/npm && npm config set cache /tmp/npm --global

RUN npm config set fetch-retries 5
RUN npm config set fetch-retry-mintimeout 20000
RUN npm config set fetch-retry-maxtimeout 60000

# Update npm to npm@latest with every dependency it bundles (tar, undici,
# brace-expansion, ip-address, ...) reinstalled at the newest version npm's own
# ranges accept. `npm install -g npm@latest` alone ships the dependencies npm
# was packed with, and scanners flagged them in every image. See
# Scripts/Docker/UpdateNpmCli.js.
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

# Per-build args (GIT_SHA / APP_VERSION) are declared where they are used: the
# build stage writes APP_VERSION into Common's package.json, and the image
# sets both at the bottom, so the layers above stay cacheable across commits.
ENV NODE_OPTIONS="--use-openssl-ca"

LABEL org.opencontainers.image.title="OneUptime Probe"
LABEL org.opencontainers.image.description="OneUptime monitoring probe — runs HTTP, TCP, ping, SSL, and synthetic monitors from any location."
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


# Upgrade OS packages and install everything the running probe needs in one
# layer:
#   - Runtime tools: bash, curl, iputils-ping, net-tools, dnsutils (dig is
#     used in DNSSEC validation), traceroute (NetworkPathMonitor execs it on
#     Linux; it was missing from the old full image too)
#   - fping: a discovery sweep pings a batch of addresses from one fping
#     rather than forking ping once per address (Utils/Discovery/DiscoveryPing)
#   - tcpdump: packet captures started from the dashboard
#     (Utils/PacketCapture). Installed in every image, run only by a probe
#     whose operator set PROBE_PACKET_CAPTURE_ENABLED=true; it writes the
#     capture to the probe's memory, never to disk.
#   - tini: a tiny init for containers to properly reap zombie processes
#   - ca-certificates: required by update-ca-certificates (intermediate certs
#     copied above)
#   - Kerberos client: required for SQL Server Integrated Authentication on
#     Linux; users provide their realm configuration and ticket cache
#   - Playwright/Chromium system libraries
#   - Microsoft ODBC Driver 18 for SQL Server, with the unixODBC libraries it
#     needs, from Microsoft's repository
# The build toolchain is not here: the build stage installs it for the native
# modules and the synthetic monitors' helpers, and the image that ships never
# has it. apt lists are removed in the same RUN so package metadata doesn't
# persist in the layer.
RUN apt-get update \
    && apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        bash curl iputils-ping fping net-tools dnsutils traceroute tcpdump tini ca-certificates \
        krb5-user \
        libnss3 libnspr4 libatk1.0-0 libatk-bridge2.0-0 libcups2 libdrm2 \
        libxkbcommon0 libxcomposite1 libxdamage1 libxfixes3 libxrandr2 \
        libgbm1 libgtk-3-0 libpango-1.0-0 libcairo2 libgdk-pixbuf2.0-0 \
        libasound2 libatspi2.0-0 \
    && curl --fail --show-error --silent --location \
        --output /tmp/packages-microsoft-prod.deb \
        https://packages.microsoft.com/config/debian/12/packages-microsoft-prod.deb \
    && dpkg -i /tmp/packages-microsoft-prod.deb \
    && rm /tmp/packages-microsoft-prod.deb \
    && apt-get update \
    && ACCEPT_EULA=Y apt-get install -y --no-install-recommends msodbcsql18 \
    && update-ca-certificates \
    && rm -rf /var/lib/apt/lists/*

#Use bash shell by default
SHELL ["/bin/bash", "-c"]

RUN mkdir -p /usr/src

ENV PRODUCTION=true

# Playwright's browsers are installed to a fixed path accessible by any runtime
# user (root or non-root).
ENV PLAYWRIGHT_BROWSERS_PATH=/ms-playwright-browsers

# Use tini as init to properly reap zombie processes (like Chrome/Chromium)
ENTRYPOINT ["/usr/bin/tini", "--"]

# ---------------------------------------------------------------------------
# build: installs Common's packages and the probe's, and compiles the
# synthetic monitors' native helpers; in production it also type-checks,
# compiles and prunes. None of this stage's layers ship in the production
# image, which copies /usr/src and the helpers out of it.
# ---------------------------------------------------------------------------
FROM base AS build

# The build toolchain: python3, make, g++ and the unixODBC headers, for
# node-gyp and the native npm modules (the SQL Server trusted-connection
# driver, msnodesqlv8, among them), and gcc for the synthetic monitors' helpers
# below. It was ~80% of the OS-package CVEs scanners reported for the probe
# image (the kernel headers g++ pulls in, linux-libc-dev, alone were ~1,900 of
# them). It stays in this stage.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        python3 make g++ unixodbc-dev \
    && rm -rf /var/lib/apt/lists/*

# Written into Common's package.json below.
ARG APP_VERSION

WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
# Set version in ./Common/package.json to the APP_VERSION
RUN sed -i "s/\"version\": \".*\"/\"version\": \"$APP_VERSION\"/g" /usr/src/Common/package.json
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
# Data Security's names-and-addresses model, which the probe runs inside its
# scanner on the databases it scans (Common/Server/Utils/DataSecurity/Model):
# its files, fetched from the revision NameAddressModel.json pins and checked
# against their SHA-256 (any other bytes stop the build), into
# /usr/src/DataSecurityModel; and of ONNX Runtime's WebAssembly package only
# what the model's thread loads in Node.js. As the App's image does
# (packages/App/Dockerfile.tpl). Scripts/Docker/FetchDataSecurityModel.js.
COPY ./packages/Common/Server/Utils/DataSecurity/Model/NameAddressModel.json /tmp/NameAddressModel.json
COPY ./Scripts/Docker/FetchDataSecurityModel.js /tmp/FetchDataSecurityModel.js
RUN node /tmp/FetchDataSecurityModel.js --manifest /tmp/NameAddressModel.json --runtime /usr/src/Common/node_modules/onnxruntime-web \
    && rm /tmp/FetchDataSecurityModel.js /tmp/NameAddressModel.json
# Common without its tests, which no image runs. They were 185 MB of this
# copy, and one of their fixtures (an SVG data URI with a script in it) is what
# ClamAV calls phishing. Left out as they are copied, because a later `rm` in
# this stage would only hide them: they would stay in this layer, for a pull
# to download and a scanner to read. Tests/Ops/ContainerImageHardening.test.js
# holds every image to this. A development container mounts them from the
# checkout (Scripts/Dev/docker-compose.dev.yml).
COPY --exclude=Tests ./packages/Common /usr/src/Common

WORKDIR /usr/src/app
# Install app dependencies first so local Playwright CLI is available
COPY ./packages/Probe/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
# The native dependency is optional for non-ODBC development environments,
# but it is required in the official image. Fail the image build if either the
# Node binding or Microsoft ODBC Driver 18 is unavailable.
RUN node -e "require('mssql/msnodesqlv8')" \
    && odbcinst -q -d -n "ODBC Driver 18 for SQL Server"

# Firefox syncs every write to its throwaway, per-check profile, and on slow
# storage the synthetic runtime's bootstrap waits for those syncs.
# SyntheticBrowser preloads this library into Firefox
# (FIREFOX_NO_SYNC_LIBRARY_PATH) so fsync()/fdatasync() return without
# flushing. Root-owned and read-only: the synthetic worker UIDs must never be
# able to replace a preloaded library. gcc comes with g++, installed at the top
# of this stage. Probe/Tests/Build/ProbeFirefoxNoSyncLibrary.test.ts pins this
# step to the path SyntheticBrowser preloads.
COPY ./packages/Probe/Utils/Monitors/SyntheticRuntime/Native/synthetic-no-sync.c /tmp/synthetic-no-sync.c
RUN mkdir -p /usr/lib/oneuptime-probe \
    && gcc -shared -fPIC -O2 -Wall -Wextra -Werror \
        -o /usr/lib/oneuptime-probe/libsynthetic-no-sync.so /tmp/synthetic-no-sync.c \
    && rm /tmp/synthetic-no-sync.c \
    && chown -R root:root /usr/lib/oneuptime-probe \
    && chmod 0755 /usr/lib/oneuptime-probe \
    && chmod 0644 /usr/lib/oneuptime-probe/libsynthetic-no-sync.so

# The synthetic runtime holds each check to the memory its browser actually
# holds, its proportional set size (PSS). The kernel shows a process's PSS only
# to a reader with that process's identity, and every check runs under a uid
# of its own, so the root supervisor reads it through this helper, which takes
# on the check's effective ids to do so (ProcessTreeMemory.ts,
# PROCESS_MEMORY_HELPER_PATH). Root-owned and 0700: only the supervisor runs
# it, and the synthetic worker UIDs can neither replace nor run it. Without it
# checks are held to the sum of their processes' RSS, which counts the
# browser's shared pages once per process and fails ordinary checks.
# Probe/Tests/Build/ProbeProcessMemoryHelper.test.ts pins this step.
COPY ./packages/Probe/Utils/Monitors/SyntheticRuntime/Native/synthetic-process-memory.c /tmp/synthetic-process-memory.c
RUN gcc -O2 -Wall -Wextra -Werror \
        -o /usr/lib/oneuptime-probe/synthetic-process-memory /tmp/synthetic-process-memory.c \
    && rm /tmp/synthetic-process-memory.c \
    && chown root:root /usr/lib/oneuptime-probe/synthetic-process-memory \
    && chmod 0700 /usr/lib/oneuptime-probe/synthetic-process-memory

{{ if eq .Env.ENVIRONMENT "development" }}
# The development image is this stage, everything installed where it runs:
# the build toolchain stays, since Start.dev.sh reinstalls and rebuilds native
# modules, and the source is mounted from the checkout
# (Scripts/Dev/docker-compose.dev.yml). Its browsers are installed as the
# production image's are (see there for the list and the purge), and the
# synthetic worker UIDs, which are not image users, can read and traverse
# every runtime file they execute or import.
RUN apt-get update \
    && npx playwright install --with-deps chromium firefox \
    && apt-get purge -y --auto-remove libavcodec59 xvfb xserver-common \
    && rm -rf /var/lib/apt/lists/* \
    && chmod -R a+rX /ms-playwright-browsers \
    && chmod -R a+rX /usr/src/Common /usr/src/app

ARG GIT_SHA
ARG APP_VERSION
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"

#Run the app
CMD [ "bash", "/usr/src/app/Start.dev.sh" ]
{{ else }}
# Copy app source, without its tests, like Common above. They import Common's,
# so the compile below type-checks neither: the Compile workflow does, on the
# checkout.
COPY --exclude=Tests ./packages/Probe /usr/src/app
# Type-check app source. The image runs the JavaScript compiled below without
# checking it, so this is where the probe's types are checked in the image.
RUN npm run compile
# Compile the probe's TypeScript and Common's to JavaScript, each file beside
# its TypeScript, as ts-node compiled them when the image ran it: the probe and
# its synthetic-check workers run JavaScript, and none of them loads TypeScript
# or ts-node. See App/Dockerfile.tpl.
RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common

# Leave in /usr/src only what the probe runs: Common pruned to the packages its
# code reaches and to the modules it loads (--source: the probe loads under
# 800 of Common's 10,700 modules, and the TypeScript, JavaScript and maps of
# the rest were about 300 MB; see the script's header), and the probe without
# its own development packages (ts-node and TypeScript go with them: it runs
# the JavaScript compiled above, and the check after the prune holds it to
# that), nor the type-check's output. The walk starts from what the probe
# runs: its entry; the synthetic-check worker, which ProcessRunner forks by a
# path SyntheticMonitor computes; the names-and-addresses model's worker thread,
# which NameAddressModelThread starts and which alone requires ONNX Runtime;
# and the stack-trace support every start command requires first. SqlMonitor
# loads the SQL Server trusted-connection driver with createRequire(), from
# the probe's own packages, which the prune keeps. npm's download cache stays
# behind in this stage. Then the synthetic worker UIDs, which are not image
# users, must be able to read and traverse every runtime file they execute or
# import.
COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js
RUN node /tmp/PruneUnreachablePackages.js \
        --entry /usr/src/app/Index.ts \
        --entry /usr/src/app/Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorker.ts \
        --entry /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelWorker.cjs \
        --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js \
        --entry-loader /usr/src/app/Utils/Monitors/SyntheticRuntime/ProcessRunner.ts \
        --entry-loader /usr/src/app/Utils/Monitors/MonitorTypes/SqlMonitor.ts \
        --entry-loader /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelThread.ts \
        --package /usr/src/Common \
        --source /usr/src/Common \
    && npm prune --omit=dev --offline --no-audit --no-fund \
    && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" \
    && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/app/build \
    && chmod -R a+rX /usr/src/Common /usr/src/app

# ---------------------------------------------------------------------------
# The image that ships: the base, the probe and its helpers as the build stage
# left them, and the browsers.
# ---------------------------------------------------------------------------
FROM base

COPY --from=build /usr/src /usr/src
COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe

WORKDIR /usr/src/app

# The browsers, with the probe's own Playwright. `--with-deps` apt-installs any
# remaining browser dependencies (fonts, GTK libs, ...), so refresh the apt
# lists first and drop them again afterwards. Synthetic worker UIDs are
# deliberately not image users, so every runtime file they execute or import
# must be world-readable/traversable. Their private HOME/TMPDIR directories are
# created under the image's standard sticky /tmp.
#
# The browser list is DELIBERATELY EXPLICIT -- do not "simplify" it back to a
# bare `npx playwright install --with-deps`. Bare installs every engine Playwright
# ships, including WebKit, which this probe can never launch: Common/Types/BrowserType.ts
# enables only Chromium and Firefox (Webkit is commented out), and
# Probe/Utils/Monitors/MonitorTypes/SyntheticMonitor.ts throws
# BadDataException("Invalid Browser Type.") for anything else. Naming the
# browsers still installs each named browser's full dependency set under
# --with-deps; it only skips WebKit's own ~250MB payload plus its exclusive apt
# deps (gstreamer, libflite, libwoff, libhyphen, libmanette), which otherwise
# survive the apt-lists cleanup on the line below.
#
# If BrowserType ever re-enables an engine, this list must be updated too --
# Probe/Tests/Build/ProbeBrowserInstall.test.ts fails loudly when they diverge.
#
# Since Playwright 1.63 Firefox's dependency list also names libavcodec59, the
# FFmpeg stack (x264/x265, dav1d, aom, libvpx, openjpeg, ... ~40 packages and
# ~160 CVEs in the scans). Firefox only dlopen()s it to decode MP4/H.264 media:
# without it Firefox still launches, renders, and plays WebM/VP9 and Ogg with
# its own decoders, which is exactly what the image did before 1.63 (1.60 never
# installed FFmpeg). So it is removed again in the same layer.
#
# Playwright's list also names xvfb, an X server for headed browsers, which
# brings xserver-common: 14 high findings in the scans. The probe launches its
# browsers headless, Playwright's default (SyntheticRuntime/SyntheticBrowser.ts),
# and a monitor's script cannot launch its own (PlaywrightCapabilityBroker.ts),
# so nothing starts them, and they go the same way. So do the OpenGL libraries
# only xvfb needed: Chromium's WebGL is its own and still works, and headless
# Firefox has none with or without them (compared on 14.0.103).
RUN apt-get update \
    && npx playwright install --with-deps chromium firefox \
    && apt-get purge -y --auto-remove libavcodec59 xvfb xserver-common \
    && rm -rf /var/lib/apt/lists/* \
    && chmod -R a+rX /ms-playwright-browsers

# Every native piece is loaded once more in the image as it ships, which never
# had the build toolchain: the SQL Server trusted-connection driver and the
# ODBC driver it uses, the custom-code monitors' sandbox (isolated-vm), and the
# process-memory helper, which run without arguments exits 2 with its usage.
# If one of them ever needs a library only the build stage has, the build
# fails here rather than the first SQL Server, custom-code or synthetic check
# in production.
RUN node -e "require('mssql/msnodesqlv8')" \
    && odbcinst -q -d -n "ODBC Driver 18 for SQL Server" \
    && node -e "require('/usr/src/Common/node_modules/isolated-vm')" \
    && { /usr/lib/oneuptime-probe/synthetic-process-memory 2>/dev/null; test $? -eq 2; }

# Per-build metadata last, so the layers above stay cacheable across commits.
ARG GIT_SHA
ARG APP_VERSION
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"
# IS_ENTERPRISE_EDITION only changes ENV metadata and is read by no build step,
# so declaring it last lets the community + enterprise passes share the heavy
# cached layers above. (/tmp/npm is already world-writable from the base setup,
# so no extra chown is needed for non-root runtimes.)
ARG IS_ENTERPRISE_EDITION=false
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}
# Run the app: package.json's start script, through sh instead of npm, so npm
# is not a second Node.js process beside the probe. tini stays PID 1 and reaps
# Chromium's children. The script sizes node's heap to the container's memory
# limit first, then runs the JavaScript compiled in the build stage. See
# App/Dockerfile.tpl for all three.
CMD [ "sh", "-c", "heap=8096; found=0; for file in \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)/memory.max\" /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do limit=$(cat \"$file\" 2>/dev/null); case $limit in ''|*[!0-9]*|????????????????*) ;; *) found=1; heap=$((limit / 1048576 * 3 / 4)); [ $heap -ge 256 ] || heap=256; case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) [ $heap -le 8096 ] || heap=8096 ;; *) max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap ;; esac; break ;; esac; done; if [ $found -eq 0 ]; then case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) ;; *) heap=$NODE_MAX_HEAP_MB; [ $heap -ge 256 ] || heap=256 ;; esac; fi; export NODE_OPTIONS=\"--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --no-node-snapshot --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js" ]
{{ end }}
