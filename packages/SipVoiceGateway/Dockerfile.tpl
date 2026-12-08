#
# OneUptime SIP Voice Gateway Dockerfile (100% offline / air-gapped capable)
#
# The standalone SIP + RTP + local TTS voice gateway: docker-compose.yml runs
# it under the sip-voice-gateway profile, and the Helm chart with
# sipVoiceGateway.enabled. Every release publishes it as
# oneuptime/sip-voice-gateway, like the Probe and the Runner.
#
# Two stages: the build stage compiles the gateway's TypeScript and does not
# ship; the image copies only the JavaScript it wrote. The gateway has no
# runtime dependencies, so the image installs none.
#

# Debian (bookworm-slim), like the Probe: eSpeak-NG and its voices come from
# Debian's own packages.
FROM public.ecr.aws/docker/library/node:26-bookworm-slim AS builder

WORKDIR /usr/src/app
COPY packages/SipVoiceGateway/package.json packages/SipVoiceGateway/package-lock.json packages/SipVoiceGateway/tsconfig.json ./
COPY packages/SipVoiceGateway/src ./src

RUN npm ci && npm run compile

FROM public.ecr.aws/docker/library/node:26-bookworm-slim

# Update npm to npm@latest with every dependency it bundles (tar, undici,
# brace-expansion, ip-address, ...) reinstalled at the newest version npm's own
# ranges accept. `npm install -g npm@latest` alone ships the dependencies npm
# was packed with, and scanners flagged them in every image. See
# Scripts/Docker/UpdateNpmCli.js.
COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js
RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js

LABEL org.opencontainers.image.title="OneUptime SIP Voice Gateway"
LABEL org.opencontainers.image.description="OneUptime SIP Voice Gateway — places on-call phone calls over your own SIP PBX, with offline speech synthesis."
LABEL org.opencontainers.image.source="https://github.com/OneUptime/oneuptime"
LABEL org.opencontainers.image.url="https://oneuptime.com"
LABEL org.opencontainers.image.documentation="https://oneuptime.com/docs"
LABEL org.opencontainers.image.vendor="OneUptime"
LABEL org.opencontainers.image.licenses="Apache-2.0"

# Install eSpeak-NG for offline multilingual speech synthesis (optional Piper models can be mounted at /voices)
RUN apt-get update \
    && apt-get install -y --no-install-recommends espeak-ng ca-certificates \
    && rm -rf /var/lib/apt/lists/*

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
