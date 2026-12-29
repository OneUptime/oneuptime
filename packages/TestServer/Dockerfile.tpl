# syntax=docker/dockerfile:1.19
#
# OneUptime-test-server-api Dockerfile
#

# build: Node.js's own image, which has npm. `npm run dev` runs in it in
# development; in production it type-checks the test server and bundles it,
# and nothing else of it ships.
FROM public.ecr.aws/docker/library/node:26-alpine3.24 AS build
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


ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1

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
# Common without its tests, which no image runs (see packages/Probe/Dockerfile.tpl).
COPY --exclude=Tests ./packages/Common /usr/src/Common

ENV PRODUCTION=true

WORKDIR /usr/src/app

# Install app dependencies
COPY ./packages/TestServer/package*.json /usr/src/app/
RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline

# Remove the build toolchain (python3/make/g++) now that all native npm modules
# have been compiled. This keeps build-time CVEs out of the runtime image.
RUN apk del .gyp

# Expose ports.
#   - 3800: OneUptime-test-server-api
EXPOSE 3800

{{ if eq .Env.ENVIRONMENT "development" }}
#Run the app
CMD [ "npm", "run", "dev" ]
{{ else }}
COPY ./packages/TestServer /usr/src/app
# Type-check app source, then bundle it with what it imports of Common into one
# file, so the image needs no packages.
RUN npm run compile \
    && /usr/src/Common/node_modules/.bin/esbuild Index.ts --bundle --platform=node --target=node26 --sourcemap --outfile=build/Index.js

# The image that ships: Alpine, the node binary and the test server's one file.
# It is not built from Node.js's own image, so it never had npm, npx or the
# packages npm brings, whose advisories scanners reported: the test server
# starts none of them (#22070).
FROM public.ecr.aws/docker/library/alpine:3.24

LABEL org.opencontainers.image.title="OneUptime Test Server"
LABEL org.opencontainers.image.description="OneUptime synthetic test server used by probes and end-to-end test suites."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

# Upgrade OS packages (Alpine security fixes published since the base image was
# built) and install the libraries the node binary is linked with.
RUN apk upgrade --no-cache && apk add --no-cache libatomic libstdc++

ENV PRODUCTION=true

COPY --from=build /usr/local/bin/node /usr/local/bin/node

WORKDIR /usr/src/app
COPY --from=build /usr/src/app/build/Index.js /usr/src/app/build/Index.js.map /usr/src/app/

# Expose ports.
#   - 3800: OneUptime-test-server-api
EXPOSE 3800

# The user Node.js's own image calls node, by number, so that Kubernetes can
# tell that it is not root.
USER 1000:1000

# Per-build metadata last so the community + enterprise passes share every heavy
# cached layer above — only this final metadata layer differs between them.
ARG GIT_SHA
ARG APP_VERSION
ARG IS_ENTERPRISE_EDITION=false
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"

CMD [ "node", "--enable-source-maps", "Index.js" ]
{{ end }}
