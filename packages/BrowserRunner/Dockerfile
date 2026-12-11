FROM mcr.microsoft.com/playwright:v1.52.0-noble

WORKDIR /app

COPY package.json ./
RUN npm install --omit=dev --no-audit --no-fund

COPY Index.js Runner.js SsrfGuard.js ./

ENV NODE_ENV=production \
    BIND_HOST=0.0.0.0 \
    PORT=4100 \
    MAX_RUNS_BEFORE_RECYCLE=50 \
    MAX_RSS_BYTES=1073741824

USER pwuser

EXPOSE 4100

HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
  CMD node -e "fetch('http://127.0.0.1:' + (process.env.PORT || 4100) + '/healthz').then(r => process.exit(r.ok ? 0 : 1)).catch(() => process.exit(1))"

CMD ["node", "Index.js"]
