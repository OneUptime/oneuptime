"use strict";

const fs = require("node:fs");
const http = require("node:http");
const { BrowserRunner } = require("./Runner");

const MAX_REQUEST_BYTES = 2 * 1024 * 1024;

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    req.on("data", (chunk) => {
      total += chunk.length;
      if (total > MAX_REQUEST_BYTES) {
        reject(
          Object.assign(new Error("Request body too large"), {
            statusCode: 413,
          }),
        );
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      try {
        const text = Buffer.concat(chunks).toString("utf8");
        resolve(text ? JSON.parse(text) : {});
      } catch {
        reject(
          Object.assign(new Error("Invalid JSON body"), { statusCode: 400 }),
        );
      }
    });
    req.on("error", reject);
  });
}

function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(statusCode, {
    "Content-Type": "application/json",
    "Cache-Control": "no-store",
    "Content-Length": Buffer.byteLength(body),
  });
  res.end(body);
}

function createServer(runner) {
  return http.createServer(async (req, res) => {
    if (req.method === "GET" && req.url === "/healthz") {
      const health = runner.getHealth();
      return sendJson(res, health.recycling ? 503 : 200, health);
    }
    if (req.method === "POST" && req.url === "/run") {
      try {
        const job = await readJsonBody(req);
        const result = await runner.runJob(job);
        return sendJson(res, 200, result);
      } catch (err) {
        const code = err && err.statusCode ? err.statusCode : 500;
        return sendJson(res, code, {
          scriptError: err instanceof Error ? err.message : String(err),
        });
      }
    }
    return sendJson(res, 404, { error: "Not Found" });
  });
}

async function startServer(options = {}) {
  const runner = options.runner || new BrowserRunner(options);
  const server = createServer(runner);
  const socketPath = options.socketPath || process.env.SOCKET_PATH || "";

  await new Promise((resolve, reject) => {
    server.once("error", reject);
    if (socketPath) {
      if (fs.existsSync(socketPath)) {
        fs.unlinkSync(socketPath);
      }
      server.listen(socketPath, resolve);
    } else {
      const host = options.host || process.env.BIND_HOST || "127.0.0.1";
      const port =
        options.port !== undefined
          ? Number(options.port)
          : Number(process.env.PORT || 4100);
      server.listen(port, host, resolve);
    }
  });

  const stop = async () => {
    await new Promise((resolve) => server.close(() => resolve()));
    await runner.closeAll();
    if (socketPath && fs.existsSync(socketPath)) {
      fs.unlinkSync(socketPath);
    }
  };

  return { server, runner, address: server.address(), stop };
}

if (require.main === module) {
  let handle = null;
  const runner = new BrowserRunner({
    maxRuns: Number(process.env.MAX_RUNS_BEFORE_RECYCLE || 50),
    maxRssBytes: Number(process.env.MAX_RSS_BYTES || 1024 * 1024 * 1024),
    onRecycle: () => {
      if (handle) {
        handle.stop().finally(() => process.exit(0));
      }
    },
  });
  startServer({ runner })
    .then((h) => {
      handle = h;
      const shutdown = () => h.stop().finally(() => process.exit(0));
      process.on("SIGTERM", shutdown);
      process.on("SIGINT", shutdown);
    })
    .catch((err) => {
      console.error(err);
      process.exit(1);
    });
}

module.exports = { createServer, startServer };
