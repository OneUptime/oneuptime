# syntax=docker/dockerfile:1.19
#
# OneUptime-Home Dockerfile
#

# Empty default seed stage for the blog clone. Locally this stays empty so
# CloneBlog.sh performs a fresh full clone; in CI build_docker_images.sh can
# override it via `--build-context blog-seed=docker-image://ghcr.io/oneuptime/home:release`
# so CloneBlog.sh seeds from the previous release's full git history and
# fetches only new commits, and ReadBlogHistory.sh starts from the history that
# release read and reads only the commits after it.
FROM scratch AS blog-seed

# Pull base image nodejs image.
FROM public.ecr.aws/docker/library/node:26-alpine3.24 AS base
RUN mkdir /tmp/npm &&  chmod 2777 /tmp/npm && chown 1000:1000 /tmp/npm && npm config set cache /tmp/npm --global

RUN npm config set fetch-retries 5
RUN npm config set fetch-retry-mintimeout 20000
RUN npm config set fetch-retry-maxtimeout 60000
# Serialize npm lifecycle scripts so esbuild's postinstall doesn't race against
# concurrent package extractions on BuildKit's overlayfs (ETXTBSY on
# /Common/node_modules/esbuild/bin/esbuild). See esbuild#1711, #2785.
RUN npm config set foreground-scripts true

# Update npm to npm@latest with every dependency it bundles (tar, undici,
# brace-expansion, ip-address, ...) reinstalled at the newest version npm's own
# ranges accept. `npm install -g npm@latest` alone ships the dependencies npm
# was packed with, and scanners flagged them in every image. See
# Scripts/Docker/UpdateNpmCli.js.
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

# Per-build args (GIT_SHA / APP_VERSION / IS_ENTERPRISE_EDITION) are declared at
# the bottom so the npm ci / compile / blog layers stay cacheable across commits
# and across the community + enterprise build passes.
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1

LABEL org.opencontainers.image.title="OneUptime Home"
LABEL org.opencontainers.image.description="OneUptime marketing site, product pages, and documentation hub."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"


# Upgrade OS packages, then install runtime tools (`git` stays — Home clones
# and updates the blog repo). --no-cache avoids retaining apk index data in the
# image layer.
RUN apk upgrade --no-cache \
    && apk add --no-cache bash curl git

#Use bash shell by default
SHELL ["/bin/bash", "-c"]

RUN mkdir /usr/src

{{ if eq .Env.ENVIRONMENT "development" }}
# Build toolchain (.gyp virtual) is installed temporarily for native npm modules
# and removed after all npm installs complete.
RUN apk add --no-cache --virtual .gyp python3 make g++

WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
# Common without its tests, which no image runs (see packages/Probe/Dockerfile.tpl).
COPY --exclude=Tests ./packages/Common /usr/src/Common
# mermaid for the blog, built from mermaid's ES module source with the
# packages npm just installed (Common/Scripts/build-mermaid-browser.js) and
# served at /oneuptime-assets/mermaid. A build that fails stops the image here
# rather than leaving a post without its diagrams. It runs after the COPY
# above so that it replaces any Common/build/mermaid-browser the build
# context brought along (a build made on a developer's machine).
RUN node /usr/src/Common/Scripts/build-mermaid-browser.js

ENV PRODUCTION=true

WORKDIR /usr/src/app

# Install app dependencies
COPY ./packages/Home/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

# Remove the build toolchain (python3/make/g++) now that all native npm modules
# have been compiled. This keeps build-time CVEs out of the runtime image.
RUN apk del .gyp

# Expose ports.
#   - 1444: OneUptime-home
EXPOSE 1444

# Clone blog repo (dev container runs as root). The dev image has no Home
# sources of its own (they are mounted), so the script is copied in for it.
COPY ./packages/Home/Scripts/CloneBlog.sh /usr/src/CloneBlog.sh
RUN bash /usr/src/CloneBlog.sh /usr/src/blog && rm /usr/src/CloneBlog.sh
COPY ./compose.quickstart.yml /usr/src/compose.quickstart.yml
COPY ./compose.quickstart.seccomp.json /usr/src/compose.quickstart.seccomp.json
#Run the app
CMD [ "npm", "run", "dev" ]
{{ else }}
# ---------------------------------------------------------------------------
# blog: clones (or seeds and incrementally fetches) the ~4 GB OneUptime blog
# with its full history as the non-root `node` user in an isolated stage.
# Running this separately from Common/Home source copies lets BuildKit cache
# the 4 GB blog layer across commits whenever BLOG_HEAD_SHA is unchanged and
# build it in parallel with the build stage on cold builds.
# ---------------------------------------------------------------------------
FROM base AS blog
RUN chown 1000:1000 /usr/src
COPY --chown=1000:1000 ./packages/Home/Scripts/CloneBlog.sh /tmp/CloneBlog.sh
ARG BLOG_HEAD_SHA=latest
USER node
RUN --mount=from=blog-seed,source=/,target=/tmp/blog-seed BLOG_SEED_DIR=/tmp/blog-seed/usr/src/blog bash /tmp/CloneBlog.sh /usr/src/blog

# ---------------------------------------------------------------------------
# blog-history: the blog's git history, which Home shows each post's
# contributors and last update from, read once here rather than by every Home
# server as it starts (Scripts/ReadBlogHistory.sh, Utils/ShippedBlogHistory.ts).
# A release build mounts the previous release's image as blog-seed: its history
# is read to that release's blog, so only the commits after it are read. With
# none, the whole history is read, in parts at once. It runs beside the build
# stage, once the blog is cloned.
# ---------------------------------------------------------------------------
FROM blog AS blog-history
COPY --chown=1000:1000 ./packages/Home/Scripts/ReadBlogHistory.sh /tmp/ReadBlogHistory.sh
RUN --mount=from=blog-seed,source=/,target=/tmp/blog-seed bash /tmp/ReadBlogHistory.sh /usr/src/blog /usr/src/blog-history /tmp/blog-seed/usr/src/blog-history

# ---------------------------------------------------------------------------
# build: installs Home's packages and Common's, type-checks Home, compiles
# both to JavaScript, builds the stylesheet, compresses what Home serves, and
# prunes the packages to what Home runs. None of this stage's layers ship:
# the last stage copies /usr/src out of it. It needs the blog only for the
# stylesheet, so everything before that runs while the blog is cloned.
# ---------------------------------------------------------------------------
FROM base AS build

# python3/make/g++ as a node-gyp safety net for native npm modules. They stay
# in this stage, so the image never has them.
RUN apk add --no-cache python3 make g++

WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline
# Of ONNX Runtime's WebAssembly package, only what Data Security's
# names-and-addresses model's thread loads in Node.js (15 MB of its 146), as
# the App's and the ingress's images have it: the prune below keeps the
# package (see there), and this image never runs its builds for browsers and
# GPUs. Nothing is fetched: Home never scans, and the image has none of the
# model's files. Scripts/Docker/FetchDataSecurityModel.js.
COPY ./Scripts/Docker/FetchDataSecurityModel.js /tmp/FetchDataSecurityModel.js
RUN node /tmp/FetchDataSecurityModel.js --runtime /usr/src/Common/node_modules/onnxruntime-web \
    && rm /tmp/FetchDataSecurityModel.js

WORKDIR /usr/src/app
COPY ./packages/Home/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

WORKDIR /usr/src/Common
# Common without its tests, which no image runs (see packages/Probe/Dockerfile.tpl).
COPY --exclude=Tests ./packages/Common /usr/src/Common
# mermaid for the blog, built from mermaid's ES module source with the
# packages npm just installed (Common/Scripts/build-mermaid-browser.js) and
# served at /oneuptime-assets/mermaid. A build that fails stops the image here
# rather than leaving a post without its diagrams. It runs after the COPY
# above so that it replaces any Common/build/mermaid-browser the build
# context brought along (a build made on a developer's machine).
RUN node /usr/src/Common/Scripts/build-mermaid-browser.js
# The shared vendor assets, the brand images and mermaid's build, each script,
# stylesheet and drawing with the brotli and the gzip Home sends in its place
# (Common/UI/esbuild-precompress.js, #12519). --write fails where a folder is
# not there or holds nothing to compress.
RUN node /usr/src/Common/UI/esbuild-precompress.js --write \
    /usr/src/Common/Server/Static/Vendor \
    /usr/src/Common/Server/Static/Brand \
    /usr/src/Common/build/mermaid-browser

WORKDIR /usr/src/app
# Copy app source. --chown sets node (UID 1000) ownership at copy time so we
# avoid a slow recursive `chown -R` over node_modules; deps stay root-owned and
# world-readable. The last stage's copy keeps both owners. Without its tests,
# like Common above: they import Common's, so the compile below type-checks
# neither, and the Compile workflow does.
COPY --chown=1000:1000 --exclude=Tests ./packages/Home /usr/src/app
COPY --chown=1000:1000 ./compose.quickstart.yml /usr/src/compose.quickstart.yml
COPY --chown=1000:1000 ./compose.quickstart.seccomp.json /usr/src/compose.quickstart.seccomp.json
# Type-check app source
RUN npm run compile
# Compile Home's TypeScript and Common's to JavaScript, each file beside its
# TypeScript, as ts-node compiled them when the image ran it: Home runs
# JavaScript, and loads neither TypeScript nor ts-node. See App/Dockerfile.tpl.
RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common
# The marketing site's Tailwind CSS (Scripts/BuildTailwindCss.ts): one
# content-hashed stylesheet that every page links, instead of the Play CDN
# runtime building the CSS in each visitor's browser. It reads the class
# attributes in the blog's posts as well as the views, so it reads the blog
# the blog stage cloned, mounted outside /usr/src so that nothing of it is in
# what the last stage copies, and --require-blog fails the build if the blog
# is not there.
RUN --mount=from=blog,source=/usr/src/blog,target=/tmp/blog TAILWIND_BLOG_ROOT=/tmp/blog npm run build:css -- --require-blog
# The site's own files and the stylesheet just built, compressed once, rather
# than by the ingress for every first visit (#12519).
RUN node /usr/src/Common/UI/esbuild-precompress.js --write Static build/tailwind

# Leave in /usr/src only what Home runs: Common pruned to the packages its
# imports and the stack-trace support its start command requires reach, and
# to the modules of its own source they load (--source: the TypeScript,
# JavaScript and maps of every other module go, and templates, fonts and
# Common's other files stay; see the script's header), Home without its own
# development packages (ts-node, TypeScript and the stylesheet's Tailwind go
# with them: it runs the JavaScript compiled above and serves the stylesheet
# built above, and the check after the prune holds it to that), and not the
# type-check's output. The stylesheet stays in build/tailwind. npm's download
# cache and the toolchain stay behind in this stage.
#
# Home's imports reach, through Common's DatabaseService, the code that starts
# Data Security's names-and-addresses model in a worker thread of its own
# (NameAddressModelThread.ts): the walk cannot tell that Home never scans, so
# it walks the thread's file (NameAddressModelWorker.cjs, which alone requires
# ONNX Runtime) as another entry, and lets the file that starts it through as
# an entry loader, as the App's and the ingress's images do.
COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js
RUN node /tmp/PruneUnreachablePackages.js --entry /usr/src/app/Index.ts --entry /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelWorker.cjs --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js --entry-loader /usr/src/Common/Server/Utils/DataSecurity/Model/NameAddressModelThread.ts --package /usr/src/Common --source /usr/src/Common \
    && npm prune --omit=dev --offline --no-audit --no-fund \
    && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" \
    && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/app/build/dist

# ---------------------------------------------------------------------------
# The image that ships: the base, the blog, and Home as the build stage left
# it.
# ---------------------------------------------------------------------------
FROM base

ENV PRODUCTION=true

# Expose ports.
#   - 1444: OneUptime-home
EXPOSE 1444

# The blog cloned as node (UID 1000), and its history read to the blog's
# commit, before Home so their layers stay cached across code commits.
COPY --from=blog --chown=1000:1000 /usr/src/blog /usr/src/blog
COPY --from=blog-history /usr/src/blog-history /usr/src/blog-history
COPY --from=build /usr/src /usr/src
# Give node ownership of /usr/src itself (non-recursive — instant) so the
# runtime UpdateBlog git operations can write inside /usr/src if needed.
RUN chown 1000:1000 /usr/src

WORKDIR /usr/src/app
USER node
# Per-build metadata last so the heavy layers above stay cacheable across commits
# and across the community + enterprise build passes.
ARG GIT_SHA
ARG APP_VERSION
ARG IS_ENTERPRISE_EDITION=false
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"
# Run the app: package.json's start script, through sh instead of npm, so node
# is the container's only Node.js process, with a heap the script sizes to the
# container's memory limit, running the JavaScript compiled in the build
# stage. See App/Dockerfile.tpl for all three.
CMD [ "sh", "-c", "heap=8096; found=0; for file in \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)/memory.max\" /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do limit=$(cat \"$file\" 2>/dev/null); case $limit in ''|*[!0-9]*|????????????????*) ;; *) found=1; heap=$((limit / 1048576 * 3 / 4)); [ $heap -ge 256 ] || heap=256; case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) [ $heap -le 8096 ] || heap=8096 ;; *) max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap ;; esac; break ;; esac; done; if [ $found -eq 0 ]; then case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) ;; *) heap=$NODE_MAX_HEAP_MB; [ $heap -ge 256 ] || heap=256 ;; esac; fi; export NODE_OPTIONS=\"--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js" ]
{{ end }}
