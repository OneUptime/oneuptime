# OneUptime Nginx: nginx, and beside it the certificate sidecar,
# oneuptime-ingress (rust/bins/oneuptime-ingress), which copies the TLS
# certificates nginx serves to disk and answers the status checks.
#
# Stage graph:
#
#   rust-build (Rust, Alpine musl)  compiles oneuptime-ingress
#   node26     (Node.js donor)      for the test stage only
#   base       nginx, bash, curl, openssl, njs -> test    adds Node.js, for packages/Nginx's tests
#                                              \-> (last) adds the configuration, run.sh and the sidecar
#
# The sidecar used to be a Node.js program (CertificateFetch.js, and Index.ts
# with Common's data layer for the database), and the image shipped Node.js,
# npm and the part of Common it loaded: 0.7 GB on disk. It now runs no
# JavaScript, and ships neither Node.js nor npm nor node_modules.
# Tests/Ops/ContainerImageHardening.test.js holds the stages to this.

# The certificate sidecar, compiled against Alpine's musl, which links it
# statically: it runs on the nginx base below as it is. The Rust toolchain and
# the C build tools its crates compile with (aws-lc-sys) stay behind in this
# stage and never ship.
FROM mirror.gcr.io/library/rust:1.100-alpine AS rust-build
RUN apk add --no-cache musl-dev gcc g++ cmake make perl linux-headers
WORKDIR /src
COPY ./rust /src/rust
WORKDIR /src/rust
RUN cargo build --release --locked --bin oneuptime-ingress

# Node 26 donor stage, for the test stage below: packages/Nginx's tests run on
# Node.js (node:test), in the image's own base. Alpine's apk nodejs package
# tops out below Node 26, so node + npm are copied from the official node
# image. The alpine release of this tag (3.24) MUST match the alpine release
# the nginx base image is pinned to (alpine3.24 in its tag) so the copied node
# binary links against the same musl/libstdc++ ABI — when the nginx base moves
# to a newer alpine, bump this tag in the same commit.
# Tests/Ops/ContainerImageHardening.test.js fails when the two differ.
FROM public.ecr.aws/docker/library/node:26-alpine3.24 AS node26

# The newest stable nginx, with its Alpine release in the tag so it cannot
# drift away from the node donor above. 1.30.9 fixes the November and
# December 2026 advisories (CVE-2026-132779 in 1.30.8; CVE-2026-137663,
# CVE-2026-141128, CVE-2026-141132, CVE-2026-141133, CVE-2026-141135 and
# CVE-2026-141138 in 1.30.9), on top of the HTTP/2 and TLS 1.3 fixes from
# 1.30.7 (#9709).
FROM nginx:1.30.9-alpine3.24 AS base

LABEL org.opencontainers.image.title="OneUptime Nginx"
LABEL org.opencontainers.image.description="OneUptime Nginx ingress — TLS termination, routing, and Let's Encrypt automation."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

# Upgrade OS packages (Alpine security fixes published since the base image
# was built), then install, in a single --no-cache layer so the apk index data
# doesn't persist in the image: bash for run.sh, curl for the status checks
# Docker Compose and the Helm chart run in the container, openssl for the
# placeholder certificate envsubst-on-templates.sh writes, and the njs module
# nginx.conf loads.
#
# The nginx base image also ships the image-filter, xslt and geoip dynamic
# modules. nginx.conf loads only the njs module, and the other three bring in
# ~30 libraries nothing here uses (libgd, tiff, libjpeg, libpng, libwebp,
# fontconfig, the X11 client libraries, libxslt, GeoIP), including tiff's
# unfixed CVEs. Removing them takes those libraries with them.
RUN apk upgrade --no-cache \
    && apk add --no-cache bash curl openssl nginx-module-njs \
    && apk del --no-cache nginx-module-image-filter nginx-module-xslt nginx-module-geoip

# ---------------------------------------------------------------------------
# test: the base with Node.js 26 and npm, which packages/Nginx's tests run on.
# The Nginx Test workflow's image job builds this stage and runs every Nginx
# test in it (Tests/Ops/NginxImageTestsInCi.test.js). Nothing of it ships.
# libstdc++ and libatomic: the copied node binary links them (libatomic on
# x86-64 from Node 26.11), and apk does not pull in what a copied binary needs.
# ---------------------------------------------------------------------------
FROM base AS test
RUN apk add --no-cache libstdc++ libatomic
COPY --from=node26 /usr/local/bin/node /usr/local/bin/node
COPY --from=node26 /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s /usr/local/lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s /usr/local/lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx

# ---------------------------------------------------------------------------
# The image that ships: nginx, its configuration, run.sh and the sidecar.
# ---------------------------------------------------------------------------
FROM base

COPY ./packages/Nginx/envsubst-on-templates.sh /etc/nginx/envsubst-on-templates.sh
COPY ./packages/Nginx/default.conf.template /etc/nginx/templates/default.conf.template
COPY ./packages/Nginx/nginx.conf /etc/nginx/nginx.conf

COPY --from=rust-build /src/rust/target/release/oneuptime-ingress /usr/local/bin/oneuptime-ingress
COPY ./packages/Nginx/run.sh /usr/src/app/run.sh

RUN chmod +x /etc/nginx/envsubst-on-templates.sh /usr/src/app/run.sh

WORKDIR /usr/src/app

# Per-build metadata last so the layers above stay cacheable across commits
# and across the community + enterprise build passes.
ARG GIT_SHA
ARG APP_VERSION
ARG IS_ENTERPRISE_EDITION=false
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"

# nginx, and the certificate sidecar beside it. Exec form so run.sh is PID 1
# directly and forwards SIGQUIT/SIGTERM cleanly to nginx and the sidecar.
CMD ["./run.sh"]
