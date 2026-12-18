#
# OneUptime SIP Voice Gateway Dockerfile (100% offline / air-gapped capable)
#
# The standalone SIP + RTP + local TTS voice gateway: docker-compose.yml runs
# it under the sip-voice-gateway profile, and the Helm chart with
# sipVoiceGateway.enabled. Every release publishes it as
# oneuptime/sip-voice-gateway, like the Probe and the Runner.
#
# Three stages: the build stage compiles the gateway's TypeScript, and the
# piper-fetcher stage downloads and verifies the pinned Piper binary; neither
# ships. The image copies only the JavaScript the build wrote and Piper's
# files. The gateway has no npm runtime dependencies, so the image installs
# none.
#

# Debian (bookworm-slim), like the Probe: eSpeak-NG and its voices come from
# Debian's own packages.
FROM public.ecr.aws/docker/library/node:26-bookworm-slim AS builder

# The image ships this stage's node binary (the last stage copies it), so it
# is checked here: Scripts/Docker/UpdateNpmCli.js refuses a Node.js below the
# oldest release its line may ship, then updates the npm that builds the
# gateway below.
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

WORKDIR /usr/src/app
COPY packages/SipVoiceGateway/package.json packages/SipVoiceGateway/package-lock.json packages/SipVoiceGateway/tsconfig.json ./
COPY packages/SipVoiceGateway/src ./src

RUN npm ci && npm run compile

# Fetch and verify the pinned multi-arch Piper ONNX neural TTS binary at build time
# so the final runtime image is 100% offline-ready with zero runtime downloads and no curl.
FROM public.ecr.aws/docker/library/debian:bookworm-slim AS piper-fetcher

ARG TARGETARCH
ARG PIPER_VERSION=2023.11.14-2
ARG PIPER_SHA256_AMD64=a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992
ARG PIPER_SHA256_ARM64=fea0fd2d87c54dbc7078d0f878289f404bd4d6eea6e7444a77835d1537ab88eb

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl tar \
    && rm -rf /var/lib/apt/lists/* \
    && case "${TARGETARCH}" in \
        amd64) PIPER_ARCH="x86_64"; PIPER_SHA256="${PIPER_SHA256_AMD64}" ;; \
        arm64) PIPER_ARCH="aarch64"; PIPER_SHA256="${PIPER_SHA256_ARM64}" ;; \
        *) echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
       esac \
    && curl -fsSL -o /tmp/piper.tar.gz \
        "https://github.com/rhasspy/piper/releases/download/${PIPER_VERSION}/piper_linux_${PIPER_ARCH}.tar.gz" \
    && echo "${PIPER_SHA256}  /tmp/piper.tar.gz" | sha256sum -c - \
    && mkdir -p /opt/piper \
    && tar -xzf /tmp/piper.tar.gz -C /opt/piper --strip-components=1 \
    && chmod 0755 /opt/piper/piper \
    && rm -f /tmp/piper.tar.gz

# Runtime starts from plain Debian and copies only the `node` binary from the
# builder stage (no npm, npx, corepack, or global node_modules): the gateway
# has zero npm runtime dependencies, and leaving npm in the shipped image only
# pulls in npm's bundled packages (tar, node-gyp, pacote, etc.).
FROM public.ecr.aws/docker/library/debian:bookworm-slim

COPY --from=builder /usr/local/bin/node /usr/local/bin/node

LABEL org.opencontainers.image.title="OneUptime SIP Voice Gateway"
LABEL org.opencontainers.image.description="OneUptime SIP Voice Gateway — places on-call phone calls over your own SIP PBX, with offline speech synthesis."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

# Install eSpeak-NG alongside the bundled Piper ONNX runtime for offline multilingual TTS.
# The base image's own Debian packages are upgraded first, as the Probe's and
# the Runner's are: the base image lags Debian's security fixes (glibc, PAM,
# zlib), and the Vulnerability gate fails on every one a newer package fixes.
RUN apt-get update \
    && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends espeak-ng ca-certificates libstdc++6 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 node \
    && useradd --uid 1000 --gid node --shell /bin/sh --create-home node \
    && mkdir -p /voices \
    && chown node:node /voices

COPY --from=piper-fetcher /opt/piper /usr/local/lib/piper
RUN ln -s /usr/local/lib/piper/piper /usr/local/bin/piper

WORKDIR /usr/src/app
COPY --from=builder /usr/src/app/package.json ./package.json
COPY --from=builder /usr/src/app/build/dist/src ./build/dist/src

ENV NODE_ENV=production
ENV PORT=3500
ENV TTS_ENGINE=auto
ENV PIPER_VOICES_DIR=/voices
ENV RTP_PORT_MIN=10000
ENV RTP_PORT_MAX=10200

EXPOSE 3500/tcp
EXPOSE 10000-10200/udp

USER node

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD node -e "fetch('http://127.0.0.1:' + (process.env.PORT || 3500) + '/healthz').then(r => process.exit(r.ok ? 0 : 1)).catch(() => process.exit(1))"

# Per-build metadata last, so the layers above stay cacheable across commits
# and across the community + enterprise build passes. APP_VERSION and the
# version label are how `npm run doctor` tells which release a container runs.
ARG GIT_SHA
ARG APP_VERSION
ARG IS_ENTERPRISE_EDITION=false
ENV GIT_SHA=${GIT_SHA}
ENV APP_VERSION=${APP_VERSION}
ENV IS_ENTERPRISE_EDITION=${IS_ENTERPRISE_EDITION}
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.version="${APP_VERSION}"

CMD ["node", "build/dist/src/Index.js"]
