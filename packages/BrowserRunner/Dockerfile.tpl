# syntax=docker/dockerfile:1.19
#
# OneUptime Browser Runner Dockerfile (oneuptime/browser-runner)
#
# Where the probe's synthetic monitors run their Playwright scripts: the
# probe (oneuptime/probe) is the Rust probe, which has no browsers, and sends
# each check to this image beside it (#14006). Each check runs in a worker
# process of its own, under a user of its own while the runner runs as root,
# whose browser reaches the network only through the check's egress proxy,
# and whose script runs inside the browser.
#
# Standalone package (packages/BrowserRunner): zero dependency on
# packages/Probe or packages/Common/Server.
#
# Stage graph:
#
#   build   Node.js's own image, which has npm: installs
#           packages/BrowserRunner's packages, compiles its TypeScript to
#           JavaScript with tsc, compiles the synthetic runtime's native
#           helpers, prunes devDependencies (ts-node, typescript, jest), and
#           removes TypeScript sources
#     -> runner  Debian with the node binary alone, tini and the browsers'
#                system libraries. Copies /usr/src and the helpers out of
#                build, and installs the browsers with the runner's own
#                Playwright, so they are always the ones it drives
#          -> test    adds npm, gcc and strace, for the package's own tests
#          -> (last)  the runner as it is: the image that ships
#
# Tests/Ops/ContainerImageHardening.test.js holds the stages to this.

# ---------------------------------------------------------------------------
# build: installs BrowserRunner's dependencies, type-checks and compiles to
# JavaScript, compiles the synthetic runtime's native helpers, and prunes
# devDependencies and TypeScript sources. None of this stage's layers ship.
# ---------------------------------------------------------------------------
FROM public.ecr.aws/docker/library/node:26-bookworm-slim AS build
RUN mkdir /tmp/npm && chmod 2777 /tmp/npm && chown 1000:1000 /tmp/npm && npm config set cache /tmp/npm --global

RUN npm config set fetch-retries 5
RUN npm config set fetch-retry-mintimeout 20000
RUN npm config set fetch-retry-maxtimeout 60000

# npm@latest with every dependency it bundles reinstalled at the newest
# version npm's own ranges accept. It also refuses a Node.js older than an
# image may ship, and the image that ships takes its node from this stage
# (Scripts/Docker/UpdateNpmCli.js).
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

ENV NODE_OPTIONS="--use-openssl-ca"

## Add Intermediate Certs
COPY ./packages/Common/SslCertificates /usr/local/share/ca-certificates
{{- if file.Exists "SslCertificates" }}
COPY ./SslCertificates /usr/local/share/ca-certificates
{{- end }}

# ca-certificates, for npm to reach the registry with the certificates copied
# above, and the C compiler for the synthetic runtime's native helpers below.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        ca-certificates gcc libc6-dev \
    && update-ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /usr/src/app
COPY ./packages/BrowserRunner/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

# The synthetic runtime's native helpers, at the paths the runtime loads them
# from: Firefox's no-sync preload (SyntheticBrowser, FIREFOX_NO_SYNC_LIBRARY_PATH)
# and the process-memory helper (ProcessTreeMemory, PROCESS_MEMORY_HELPER_PATH).
# Root-owned, the helper 0700: the checks' users can neither replace nor run it.
COPY ./packages/BrowserRunner/src/SyntheticRuntime/Native/synthetic-no-sync.c /tmp/synthetic-no-sync.c
RUN mkdir -p /usr/lib/oneuptime-probe \
    && gcc -shared -fPIC -O2 -Wall -Wextra -Werror \
        -o /usr/lib/oneuptime-probe/libsynthetic-no-sync.so /tmp/synthetic-no-sync.c \
    && rm /tmp/synthetic-no-sync.c \
    && chown -R root:root /usr/lib/oneuptime-probe \
    && chmod 0755 /usr/lib/oneuptime-probe \
    && chmod 0644 /usr/lib/oneuptime-probe/libsynthetic-no-sync.so
COPY ./packages/BrowserRunner/src/SyntheticRuntime/Native/synthetic-process-memory.c /tmp/synthetic-process-memory.c
RUN gcc -O2 -Wall -Wextra -Werror \
        -o /usr/lib/oneuptime-probe/synthetic-process-memory /tmp/synthetic-process-memory.c \
    && rm /tmp/synthetic-process-memory.c \
    && chown root:root /usr/lib/oneuptime-probe/synthetic-process-memory \
    && chmod 0700 /usr/lib/oneuptime-probe/synthetic-process-memory

# Only tsconfig.json and src/ enter the build stage (never Tests/). Type-check
# and emit CommonJS JavaScript + source maps into build/dist/src/, then prune
# development packages (ts-node, typescript, jest), verify neither ts-node nor
# typescript remains installed, drop TypeScript sources and the lock file,
# which still lists those development packages, and make everything
# world-readable so each check's non-root worker user can execute and import it.
COPY ./packages/BrowserRunner/tsconfig.json /usr/src/app/
COPY ./packages/BrowserRunner/src /usr/src/app/src
RUN npm run compile \
    && npm prune --omit=dev --offline --no-audit --no-fund \
    && node -e "for (const name of ['ts-node', 'typescript']) { let found = ''; try { found = require.resolve(name, { paths: ['/usr/src/app'] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" \
    && rm -rf /usr/src/app/src /usr/src/app/tsconfig.json /usr/src/app/package-lock.json \
    && chmod -R a+rX /usr/src/app

# ---------------------------------------------------------------------------
# runner: what ships. Debian, the node binary, the runner and its helpers as
# the build stage left them, and the browsers. It is not built from Node.js's
# own image, so it never had npm, npx or the packages npm brings (#22070): the
# runner starts none of them, and scanners reported each of their advisories.
# ---------------------------------------------------------------------------
FROM public.ecr.aws/docker/library/debian:bookworm-slim AS runner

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

# What the running runner needs, in one layer: the libraries the node binary
# is linked with (libatomic1, libstdc++6); tini, to reap the browsers'
# processes; ca-certificates, for update-ca-certificates and the
# certificates copied above; and the browsers' system libraries. The build
# toolchain is not here: the build stage installs it, and the image that
# ships never has it.
RUN apt-get update \
    && apt-get upgrade -y \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        libatomic1 libstdc++6 \
        tini ca-certificates \
        libnss3 libnspr4 libatk1.0-0 libatk-bridge2.0-0 libcups2 libdrm2 \
        libxkbcommon0 libxcomposite1 libxdamage1 libxfixes3 libxrandr2 \
        libgbm1 libgtk-3-0 libpango-1.0-0 libcairo2 libgdk-pixbuf2.0-0 \
        libasound2 libatspi2.0-0 \
    && update-ca-certificates \
    && rm -rf /var/lib/apt/lists/*

ENV PRODUCTION=true

# Playwright's browsers are installed to a fixed path any user can read.
ENV PLAYWRIGHT_BROWSERS_PATH=/ms-playwright-browsers

ENTRYPOINT ["/usr/bin/tini", "--"]

COPY --from=build /usr/local/bin/node /usr/local/bin/node
COPY --from=build /usr/src /usr/src
COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe

WORKDIR /usr/src/app

# The browsers, with the runner's own Playwright, so they are the revisions
# it drives, and started with node, for there is no npx here. Chromium and
# Firefox only: BrowserType enables no other. And no headless shell, the
# smaller second Chromium that Playwright installs beside the first: every
# check runs in Chromium itself (findBrowserExecutable, #22178). FFmpeg
# (libavcodec59), xvfb and xserver-common go again in the same layer: the
# browsers run headless and play WebM and Ogg with their own decoders.
RUN apt-get update \
    && node node_modules/playwright/cli.js install --with-deps --no-shell chromium firefox \
    && apt-get purge -y --auto-remove libavcodec59 xvfb xserver-common \
    && rm -rf /var/lib/apt/lists/* \
    && chmod -R a+rX /ms-playwright-browsers

# The process-memory helper is loaded once more in the image as it ships,
# which never had the build toolchain: run without arguments, it exits 2.
RUN { /usr/lib/oneuptime-probe/synthetic-process-memory 2>/dev/null; test $? -eq 2; }

# Pre-create the key directory owned by 65532:65532 so Docker copies that
# ownership into newly initialized named volumes (browser-runner-key) when
# Compose runs browser-runner as numeric nonroot 65532:65532 (#16618).
RUN mkdir -p /run/oneuptime-browser-runner \
    && chown 65532:65532 /run/oneuptime-browser-runner \
    && chmod 0750 /run/oneuptime-browser-runner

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
CMD [ "node", "--no-node-snapshot", "--enable-source-maps", "build/dist/src/Index.js" ]

# ---------------------------------------------------------------------------
# test: the runner, with what packages/BrowserRunner's tests need besides: npm,
# which runs them; the compiler the build stage has, for the tests of the
# native helpers; and strace, which counts Firefox's syncs and slows Chromium's
# storage down. The Browser Runner Test workflow builds this stage and runs
# every test in it (Tests/Ops/PackageTestsRunInCi.test.js). Nothing of it
# ships. CI: a test that lacks a tool fails here, and is not skipped.
# ---------------------------------------------------------------------------
FROM runner AS test
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        gcc libc6-dev strace \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s /usr/local/lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm
ENV CI=true

# ---------------------------------------------------------------------------
# The image that ships, which a build without a target builds: the runner.
# ---------------------------------------------------------------------------
FROM runner
