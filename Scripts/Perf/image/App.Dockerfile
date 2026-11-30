# The App as its production image runs it (packages/App/Dockerfile.tpl's
# community stage): node:26-alpine3.24 (musl), npm ci of Common and App,
# the sources at /usr/src/Common and /usr/src/app, compiled to JavaScript
# beside them as the image's build compiles them, the node user and the
# image's own CMD. Left out: the frontends' production builds (the
# Dashboard's bundle is copied in from the checkout), the build-time type
# check and the prune of the packages the App does not reach.
FROM public.ecr.aws/docker/library/node:26-alpine3.24
RUN apk upgrade --no-cache \
    && apk add --no-cache bash curl \
    && apk add --no-cache --virtual .gyp python3 make g++
SHELL ["/bin/bash", "-c"]
RUN mkdir /usr/src
WORKDIR /usr/src/Common
COPY packages/Common/package*.json /usr/src/Common/
RUN npm ci --prefer-offline --no-audit --no-fund
WORKDIR /usr/src/app
COPY packages/App/package*.json /usr/src/app/
RUN npm ci --prefer-offline --no-audit --no-fund && rm -rf node_modules/aedes/examples
RUN apk del .gyp
COPY packages/Common /usr/src/Common
COPY --chown=1000:1000 packages/App /usr/src/app
RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common
ENV PRODUCTION=true
ENV IS_ENTERPRISE_EDITION=false
USER node
CMD [ "sh", "-c", "heap=8096; found=0; for file in \"/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)/memory.max\" /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory/memory.limit_in_bytes; do limit=$(cat \"$file\" 2>/dev/null); case $limit in ''|*[!0-9]*|????????????????*) ;; *) found=1; heap=$((limit / 1048576 * 3 / 4)); [ $heap -ge 256 ] || heap=256; case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) [ $heap -le 8096 ] || heap=8096 ;; *) max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap ;; esac; break ;; esac; done; if [ $found -eq 0 ]; then case ${NODE_MAX_HEAP_MB:-} in ''|*[!0-9]*|????????*) ;; *) heap=$NODE_MAX_HEAP_MB; [ $heap -ge 256 ] || heap=256 ;; esac; fi; export NODE_OPTIONS=\"--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}\" && exec node --no-node-snapshot --require Common/Server/Utils/TsNode/PrecompiledSourceMaps.js Index.js" ]
