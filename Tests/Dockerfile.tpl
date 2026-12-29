# OneUptime test image (oneuptime/test): what `helm test` runs. The chart gives
# it the whole script (HelmChart/Public/oneuptime/files/helm-test.js) as
# `node -e`, so node is all it needs. The suites in this folder run from a
# checkout, never in an image, and are not in this one.

# node: Node.js's own image, for its node binary. UpdateNpmCli.js refuses one
# that is older than an image may ship; the npm it updates stays in this stage.
FROM public.ecr.aws/docker/library/node:26-alpine3.24 AS node
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

# The image that ships: Alpine and the node binary. It is not built from
# Node.js's own image, so it never had npm, npx or the packages npm brings,
# whose advisories scanners reported: nothing in it starts them (#22070).
FROM public.ecr.aws/docker/library/alpine:3.24

LABEL org.opencontainers.image.title="OneUptime Tests"
LABEL org.opencontainers.image.description="Runs the script with which helm test checks a OneUptime install from inside its cluster."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

# Upgrade OS packages (Alpine security fixes published since the base image was
# built) and install the libraries the node binary is linked with, in a single
# layer with --no-cache so the apk index data doesn't persist in the image.
RUN apk upgrade --no-cache && apk add --no-cache libatomic libstdc++

COPY --from=node /usr/local/bin/node /usr/local/bin/node

# The user Node.js's own image calls node, by number, so that Kubernetes can
# tell that it is not root.
USER 1000:1000

# Per-build metadata last so the layers above stay cacheable across the
# community + enterprise build passes.
ARG GIT_SHA
ARG APP_VERSION
ARG IS_ENTERPRISE_EDITION=false
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"

CMD ["node"]
