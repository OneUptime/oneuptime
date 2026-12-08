# Multi-stage Dockerfile for OneUptime SIP Voice Gateway (100% offline / air-gapped capable)
FROM node:26-bookworm-slim AS builder

WORKDIR /usr/src/app
COPY packages/SipVoiceGateway/package.json packages/SipVoiceGateway/package-lock.json packages/SipVoiceGateway/tsconfig.json ./
COPY packages/SipVoiceGateway/src ./src

RUN npm ci && npm run compile

# Fetch and verify the pinned multi-arch Piper ONNX neural TTS binary at build time
# so the final runtime image is 100% offline-ready with zero runtime downloads and no curl.
FROM debian:bookworm-slim AS piper-fetcher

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

FROM node:26-bookworm-slim

# Install eSpeak-NG alongside the bundled Piper ONNX runtime for offline multilingual TTS
RUN apt-get update \
    && apt-get install -y --no-install-recommends espeak-ng ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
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

CMD ["node", "build/dist/src/Index.js"]
