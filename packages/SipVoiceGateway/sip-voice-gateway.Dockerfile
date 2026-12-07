# Multi-stage Dockerfile for OneUptime SIP Voice Gateway (100% offline / air-gapped capable)
FROM node:26-bookworm-slim AS builder

WORKDIR /usr/src/app
COPY packages/SipVoiceGateway/package.json packages/SipVoiceGateway/package-lock.json packages/SipVoiceGateway/tsconfig.json ./
COPY packages/SipVoiceGateway/src ./src

RUN npm ci && npm run compile

FROM node:26-bookworm-slim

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

CMD ["node", "build/dist/src/Index.js"]
