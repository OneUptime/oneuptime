# syntax=docker/dockerfile:1.19
#
# OneUptime-Home Dockerfile
#

# Empty default seed stage for the blog clone. Locally this stays empty so
# CloneBlog.sh performs a fresh full clone; in CI build_docker_images.sh can
# override it via `--build-context blog-seed=docker-image://ghcr.io/oneuptime/home:release`
# so CloneBlog.sh seeds from the previous release's full git history and
# fetches only new commits.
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
#Run the app
CMD [ "npm", "run", "dev" ]
{{ else }}
# ---------------------------------------------------------------------------
# blog: clones (or seeds and incrementally fetches) the ~4 GB OneUptime blog
# with its full history as the non-root `node` user in an isolated stage.
# Running this separately from Common/Home source copies lets BuildKit cache
# the 4 GB blog layer across commits whenever BLOG_HEAD_SHA is unchanged and
# build it in parallel with npm ci on cold builds.
# ---------------------------------------------------------------------------
FROM base AS blog
RUN chown 1000:1000 /usr/src
COPY --chown=1000:1000 ./packages/Home/Scripts/CloneBlog.sh /tmp/CloneBlog.sh
ARG BLOG_HEAD_SHA=latest
USER node
RUN --mount=from=blog-seed,source=/,target=/tmp/blog-seed BLOG_SEED_DIR=/tmp/blog-seed/usr/src/blog bash /tmp/CloneBlog.sh /usr/src/blog

# ---------------------------------------------------------------------------
# Final production image. Dependencies and the cached blog layer come before
# Common/Home sources so ordinary code changes never re-clone, re-compress, or
# re-upload the ~4 GB blog layer.
# ---------------------------------------------------------------------------
FROM base

# Build toolchain (.gyp virtual) is installed temporarily for native npm modules
# and is removed after all npm installs complete (see `apk del .gyp` below).
RUN apk add --no-cache --virtual .gyp python3 make g++

WORKDIR /usr/src/Common
COPY ./packages/Common/package*.json /usr/src/Common/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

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

# Bring in the blog cloned as node (UID 1000) before Common/Home sources so its
# ~4 GB layer stays cached across code commits.
COPY --from=blog --chown=1000:1000 /usr/src/blog /usr/src/blog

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
# world-readable. Without its tests, like Common above: they import Common's, so
# the compile below type-checks neither, and the Compile workflow does.
COPY --chown=1000:1000 --exclude=Tests ./packages/Home /usr/src/app
COPY --chown=1000:1000 ./compose.quickstart.yml /usr/src/compose.quickstart.yml
# Type-check app source
RUN npm run compile
# Compile Home's TypeScript and Common's to JavaScript, each file beside its
# TypeScript, as ts-node compiled them when the image ran it: Home runs
# JavaScript, and loads neither TypeScript nor ts-node. See App/Dockerfile.tpl.
RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common
# Give node ownership of /usr/src itself (non-recursive — instant) so the
# runtime UpdateBlog git operations can write inside /usr/src if needed, and
# /usr/src/app/build so the Tailwind build below can write build/tailwind into it.
RUN mkdir -p /usr/src/app/build && chown 1000:1000 /usr/src /usr/src/app/build
USER node
# The marketing site's Tailwind CSS (Scripts/BuildTailwindCss.ts): one
# content-hashed stylesheet that every page links, instead of the Play CDN
# runtime building the CSS in each visitor's browser. It reads the class
# attributes in the blog's posts as well as the views, so it runs after the
# blog is in place, and --require-blog fails the build if the blog is not there.
RUN npm run build:css -- --require-blog
# The site's own files and the stylesheet just built, compressed once, rather
# than by the ingress for every first visit (#12519).
RUN node /usr/src/Common/UI/esbuild-precompress.js --write Static build/tailwind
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
# container's memory limit, running the JavaScript compiled above. See
# App/Dockerfile.tpl for all three.
CMD [ "sh", "-c", "heap=8096; found=0; for file in \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)/memory.max\" /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do limit=$(cat \"$file\" 2>/dev/null); case $limit in ''|*[!0-9]*|????????????????*) ;; *) found=1; heap=$((limit / 1048576 * 3 / 4)); [ $heap -ge 256 ] || heap=256; case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) [ $heap -le 8096 ] || heap=8096 ;; *) max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap ;; esac; break ;; esac; done; if [ $found -eq 0 ]; then case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) ;; *) heap=$NODE_MAX_HEAP_MB; [ $heap -ge 256 ] || heap=256 ;; esac; fi; export NODE_OPTIONS=\"--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js" ]
{{ end }}
